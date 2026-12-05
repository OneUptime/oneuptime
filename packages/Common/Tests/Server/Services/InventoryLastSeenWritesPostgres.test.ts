import Entities from "../../../Models/DatabaseModels/Index";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import PostgresAppInstance from "../../../Server/Infrastructure/PostgresDatabase";
import InventoryItemRelationshipService from "../../../Server/Services/InventoryItemRelationshipService";
import InventoryItemService from "../../../Server/Services/InventoryItemService";
import OpenStackResourceService, {
  ParsedOpenStackResource,
} from "../../../Server/Services/OpenStackResourceService";
import logger from "../../../Server/Utils/Logger";
import {
  COARSE_LAST_SEEN_STEP_IN_MS,
  CoarseLastSeenAtBackfillPage,
  getStaleEntitiesQuery,
  getStaleRelationshipsQuery,
} from "../../../Server/Utils/Telemetry/InventoryLastSeen";
import { ExtractedEntity } from "../../../Server/Utils/Telemetry/TelemetryEntity";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import OneUptimeDate from "../../../Types/Date";
import ObjectID from "../../../Types/ObjectID";
import {
  OPENSTACK_SERVICE_STATUS_UP,
  OpenStackResourceKind,
  OpenStackServiceType,
} from "../../../Types/OpenStack/OpenStackResourceKind";
import EntityRelationshipType from "../../../Types/Telemetry/EntityRelationshipType";
import EntitySource from "../../../Types/Telemetry/EntitySource";
import EntityType from "../../../Types/Telemetry/EntityType";
import { EntityRelationshipEdge } from "../../../Utils/Telemetry/EntityRelationship";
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
import { DataSource, Logger as TypeOrmLogger } from "typeorm";

/*
 * WHAT "STILL HERE" WRITES TO POSTGRES, AND WHAT THE PRUNE READS (#12217).
 *
 * The entity registry bumps the lastSeenAt of every inventory item and
 * relationship telemetry still reports, once in each five-minute window,
 * and an OpenStack scrape touches every part it still sees at least every
 * five minutes. lastSeenAt had an index of its own on all three tables, so
 * none of those writes could be HOT: each wrote an entry into every index
 * of its table and left a dead one in each for vacuum. Now the inventory
 * tables index coarseLastSeenAt - lastSeenAt a day at a time - for the
 * prune, and OpenStackResource indexes neither, and keeps half of each page
 * free for the second version of every part a scrape rewrites. Only a
 * database answers whether that is HOT, so this runs the services' own code
 * and reads the table's counts after each round:
 *
 *   - the migrated tables: no index names lastSeenAt; the prune's index of
 *     each inventory table holds coarseLastSeenAt of discovered rows; the
 *     parts keep half of each page free, the inventory the default;
 *   - an item or a relationship seen again within the day is written its
 *     lastSeenAt alone - coarseLastSeenAt stays - as a HOT update, but for
 *     the few that find a page as full as the inserts left it; nearly every
 *     bump of an hour of reports is HOT, where as the tables were before
 *     (lastSeenAt indexed) none was;
 *   - a day on, coarseLastSeenAt takes one step, the one bump of the day that
 *     is not HOT, and the bumps after it are HOT again;
 *   - the prune reads only the index of the coarse copy - of every project's
 *     discovered rows, the ones of its type whose coarse copy is before the
 *     cutoff - and deletes exactly the rows last seen before it: one seen
 *     since, though its coarse copy is older, stays, as do the rows mirrored
 *     from inventory and made by hand however old their lastSeenAt;
 *   - the backfill writes coarseLastSeenAt for the discovered rows that were
 *     seen and have none, a page at a time, leaves the rest - and a row a
 *     bump wrote first - alone, and writes nothing the second time;
 *   - an OpenStack scrape's touch of the parts it sees unchanged is HOT
 *     where it was not before - and few would be without the room the table
 *     keeps - and the age-out still deletes exactly the parts that went,
 *     through one of the cloud's own indexes of its kinds.
 *
 * Opt in with RUN_POSTGRES_INVENTORY_LAST_SEEN_WRITES_TESTS=true against a
 * Postgres migrated to the current head - the Postgres Schema Drift
 * workflow's database right after its drift check (CI runs it in
 * .github/workflows/postgres-schema-drift.yaml). The three tables'
 * structure is cloned into a unique schema that is dropped afterwards, and
 * public's indexes of each are built on the clone under their own names;
 * LIKE does not copy a table's fillfactor, so each test sets the migrated
 * one. One connection, so each statement's counts are flushed before they
 * are read (pg_stat_force_next_flush). Credentials from DATABASE_USERNAME /
 * DATABASE_PASSWORD, database from
 * INVENTORY_LAST_SEEN_WRITES_TEST_DATABASE_NAME or DATABASE_NAME, endpoint
 * from INVENTORY_LAST_SEEN_WRITES_TEST_DATABASE_HOST / _PORT (default
 * localhost:5400).
 */
const describePostgres: typeof describe.skip =
  process.env["RUN_POSTGRES_INVENTORY_LAST_SEEN_WRITES_TESTS"] === "true"
    ? describe
    : describe.skip;

/*
 * The hours of reports are 26 reports of some 500 statements each, on one
 * connection, and a test that outlives its timeout keeps writing into the
 * next one's tables.
 */
jest.setTimeout(10 * 60 * 1000);

const ITEMS: string = "InventoryItem";
const RELATIONSHIPS: string = "InventoryItemRelationship";
const PARTS: string = "OpenStackResource";
const TABLES: Array<string> = [ITEMS, RELATIONSHIPS, PARTS];

/*
 * The fillfactor the migrations leave each table: null for the default. The
 * registry bumps a row a statement, so a page is pruned between bumps; a
 * scrape rewrites its parts 500 a statement, so a page needs room for a
 * second version of every row on it (SetOpenStackResourceFillfactor).
 */
const FILLFACTOR: Record<string, number | null> = {
  [ITEMS]: null,
  [RELATIONSHIPS]: null,
  [PARTS]: 50,
};

// Columns every row the services write fills; every other NOT NULL is relaxed.
const KEPT_NOT_NULL: Array<string> = [
  "_id",
  "createdAt",
  "updatedAt",
  "version",
  "projectId",
];

// The indexes the migrations build for the prune, and the ones they drop.
const ITEMS_PRUNE_INDEX: string = "IDX_b140d8433367b4777ccdc7b4f8";
const RELATIONSHIPS_PRUNE_INDEX: string = "IDX_0e23cedf8c8b956ffa7bc262d3";
const DROPPED: Record<string, string> = {
  [ITEMS]: "IDX_f624a34cbb01fafd0bada7ae34",
  [RELATIONSHIPS]: "IDX_5ff147fc0c3c2d8c1c3cd4a945",
  [PARTS]: "IDX_654a3245ff88260f315f75afb1",
};

// pg_get_indexdef's " ON <table> USING ", to build an index on the clone.
const ON_TABLE: RegExp = / ON (?:public\.)?"?\w+"? USING /;

// A statement that narrows by the coarse copy: its WHERE names it.
const NARROWS_BY_COARSE_COPY: RegExp = /\bWHERE\b[\s\S]*"coarseLastSeenAt"/;
const A_SELECT: RegExp = /^SELECT/;
// A plan node that reads something: "Seq Scan", "Index Scan", ...
const A_SCAN: RegExp = / Scan$/;
// From scansOf: a scan of a primary key, and the index a scan reads.
const ON_A_PRIMARY_KEY: RegExp = / on PK_\w+$/;
const ON_AN_INDEX: RegExp = / on (\w+)$/;

const PROJECT_ID: ObjectID = ObjectID.generate();
const CLOUD_ID: ObjectID = ObjectID.generate();
const MINUTE: number = 60 * 1000;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;
const T0: Date = new Date("2026-12-04T10:00:30.000Z");

// A cluster's worth of what the registry holds: nodes, namespaces, pods.
const NODES: number = 12;
const NAMESPACES: number = 8;
const PODS: number = 160;
const ROWS: number = NODES + NAMESPACES + PODS;
const EDGES: number = 2 * PODS;

function at(minutes: number): Date {
  return new Date(T0.getTime() + minutes * MINUTE);
}

// Entity keys are 16 hex characters: a type's digit, then the index.
function key(prefix: string, index: number): string {
  return `${prefix}${index.toString(16).padStart(15, "0")}`;
}

function pod(index: number): ExtractedEntity {
  const name: string = `checkout-7d9f8c6b5d-${index.toString().padStart(4, "0")}`;
  return {
    entityType: EntityType.KubernetesPod,
    entityKey: key("a", index),
    identifyingAttributes: {
      "k8s.cluster.name": "production",
      "k8s.namespace.name": `team-${index % NAMESPACES}`,
      "k8s.pod.name": name,
    },
    descriptiveAttributes: {
      "k8s.pod.uid": `0b9c7a52-6f1e-4d2b-9a8e-${index.toString().padStart(12, "0")}`,
      "k8s.node.name": `node-${index % NODES}`,
      "k8s.deployment.name": "checkout",
      "k8s.replicaset.name": "checkout-7d9f8c6b5d",
      "container.image.name": "registry.example.com/shop/checkout",
      "container.image.tag": "1.42.7",
      "service.version": "1.42.7",
    },
  };
}

function node(index: number): ExtractedEntity {
  return {
    entityType: EntityType.KubernetesNode,
    entityKey: key("b", index),
    identifyingAttributes: {
      "k8s.cluster.name": "production",
      "k8s.node.name": `node-${index}`,
    },
    descriptiveAttributes: {
      "k8s.node.uid": `5f1c2d3e-aaaa-4bbb-8ccc-${index.toString().padStart(12, "0")}`,
      "os.type": "linux",
      "host.arch": "amd64",
    },
  };
}

function namespace(index: number): ExtractedEntity {
  return {
    entityType: EntityType.KubernetesNamespace,
    entityKey: key("c", index),
    identifyingAttributes: {
      "k8s.cluster.name": "production",
      "k8s.namespace.name": `team-${index}`,
    },
  };
}

function cluster(): Array<ExtractedEntity> {
  const entities: Array<ExtractedEntity> = [];
  for (let index: number = 0; index < NODES; index++) {
    entities.push(node(index));
  }
  for (let index: number = 0; index < NAMESPACES; index++) {
    entities.push(namespace(index));
  }
  for (let index: number = 0; index < PODS; index++) {
    entities.push(pod(index));
  }
  return entities;
}

// Each pod runs on its node and is a member of its namespace.
function edges(): Array<EntityRelationshipEdge> {
  const all: Array<EntityRelationshipEdge> = [];
  for (let index: number = 0; index < PODS; index++) {
    all.push({
      fromEntityKey: pod(index).entityKey,
      toEntityKey: node(index % NODES).entityKey,
      relationshipType: EntityRelationshipType.RunsOn,
    });
    all.push({
      fromEntityKey: pod(index).entityKey,
      toEntityKey: namespace(index % NAMESPACES).entityKey,
      relationshipType: EntityRelationshipType.MemberOf,
    });
  }
  return all;
}

interface TableCounts {
  updates: number;
  hot: number;
}

interface Statement {
  sql: string;
  params: Array<unknown>;
}

/*
 * Every statement TypeORM sends, as it sends it: what the prune and the
 * age-out ask Postgres, to EXPLAIN.
 */
class StatementRecorder implements TypeOrmLogger {
  public statements: Array<Statement> = [];

  public logQuery(query: string, parameters?: Array<unknown>): void {
    this.statements.push({ sql: query, params: parameters || [] });
  }

  public logQueryError(): void {
    return;
  }

  public logQuerySlow(): void {
    return;
  }

  public logSchemaBuild(): void {
    return;
  }

  public logMigration(): void {
    return;
  }

  public log(): void {
    return;
  }
}

interface PlanNode {
  "Node Type": string;
  "Index Name"?: string;
  "Relation Name"?: string;
  Plans?: Array<PlanNode>;
}

function nodesOf(plan: PlanNode): Array<PlanNode> {
  return [
    plan,
    ...(plan.Plans || []).flatMap((child: PlanNode): Array<PlanNode> => {
      return nodesOf(child);
    }),
  ];
}

describePostgres(
  "what the inventory's last seen writes, and what the prune reads, on Postgres (#12217)",
  () => {
    const schema: string = `inventory_last_seen_${ObjectID.generate()
      .toString()
      .replace(/-/g, "")
      .substring(0, 12)}`;
    const recorder: StatementRecorder = new StatementRecorder();
    let database: DataSource;

    async function countsOf(table: string): Promise<TableCounts> {
      await database.query("SELECT pg_stat_force_next_flush()");
      await database.query("SELECT pg_stat_clear_snapshot()");
      const stored: Array<{ updates: number; hot: number }> =
        await database.query(
          `SELECT pg_stat_get_tuples_updated(c."oid")::int AS "updates",
                  pg_stat_get_tuples_hot_updated(c."oid")::int AS "hot"
             FROM pg_class c
            WHERE c."oid" = $1::regclass`,
          [`"${schema}"."${table}"`],
        );
      return stored[0]!;
    }

    /*
     * A round's touches are HOT only where their pages have room for the
     * new versions, and a page has that room once the rounds before have
     * had their old versions pruned from it - which no snapshot or
     * transaction older than those versions may still need. Any backend of
     * the database can hold one: autovacuum's analyze of another of its
     * tables does, now and then, and a round that met it moved its rows (in
     * CI, the OpenStack case's last three scrapes: 26, 276 and 54 HOT of
     * 301). So a round first waits for every snapshot and transaction older
     * than the rounds before it to end, and measures the table's room.
     */
    async function untilNothingOlderIsHeld(): Promise<void> {
      const now: Array<{ next: string }> = await database.query(
        `SELECT (pg_snapshot_xmax(pg_current_snapshot())::text::numeric % 4294967296)::text AS "next"`,
      );
      const deadline: number = Date.now() + 2 * 60 * 1000;
      for (;;) {
        const holders: Array<{
          pid: number;
          backend_type: string;
          query: string;
        }> = await database.query(
          `SELECT pid, backend_type, left(query, 200) AS query
             FROM pg_stat_activity
            WHERE datname = current_database()
              AND pid <> pg_backend_pid()
              AND (age(backend_xmin) > age($1::xid)
                   OR age(backend_xid) > age($1::xid))`,
          [now[0]!.next],
        );
        if (holders.length === 0) {
          return;
        }
        if (Date.now() > deadline) {
          throw new Error(
            `Still held two minutes on, older than the rounds before: ${JSON.stringify(holders)}`,
          );
        }
        await new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, 50);
        });
      }
    }

    // What a round of writes cost each table.
    async function writesOf(
      tables: Array<string>,
      write: () => Promise<void>,
    ): Promise<Record<string, TableCounts>> {
      await untilNothingOlderIsHeld();
      const before: Record<string, TableCounts> = {};
      for (const table of tables) {
        before[table] = await countsOf(table);
      }
      await write();
      const written: Record<string, TableCounts> = {};
      for (const table of tables) {
        const after: TableCounts = await countsOf(table);
        written[table] = {
          updates: after.updates - before[table]!.updates,
          hot: after.hot - before[table]!.hot,
        };
      }
      return written;
    }

    function sum(rounds: Array<TableCounts>): TableCounts {
      return rounds.reduce(
        (total: TableCounts, round: TableCounts): TableCounts => {
          return {
            updates: total.updates + round.updates,
            hot: total.hot + round.hot,
          };
        },
        { updates: 0, hot: 0 },
      );
    }

    // The room the migrations keep on a table's pages; null for the default of 100.
    async function fillfactorOf(
      table: string,
      tableSchema: string,
    ): Promise<number | null> {
      const stored: Array<{ reloptions: Array<string> | null }> =
        await database.query(
          `SELECT reloptions FROM pg_class WHERE oid = $1::regclass`,
          [`"${tableSchema}"."${table}"`],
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

    async function indexesOf(
      table: string,
      tableSchema: string = schema,
    ): Promise<Map<string, string>> {
      const stored: Array<{ name: string; definition: string }> =
        await database.query(
          `SELECT indexname AS "name", indexdef AS "definition"
             FROM pg_indexes WHERE schemaname = $1 AND tablename = $2`,
          [tableSchema, table],
        );
      return new Map<string, string>(
        stored.map((index: { name: string; definition: string }) => {
          return [index.name, index.definition];
        }),
      );
    }

    // Public's indexes of a table, built on the clone under their own names.
    async function copyIndexes(table: string): Promise<void> {
      const indexes: Array<{ name: string; definition: string }> =
        await database.query(
          `SELECT ic.relname AS "name", pg_get_indexdef(i.indexrelid) AS "definition"
             FROM pg_index i
             JOIN pg_class ic ON ic.oid = i.indexrelid
            WHERE i.indrelid = $1::regclass AND i.indisvalid`,
          [`public."${table}"`],
        );
      expect(indexes.length).toBeGreaterThan(1);
      for (const index of indexes) {
        if (!ON_TABLE.test(index.definition)) {
          throw new Error(
            `Cannot copy an index of ${table}: ${index.definition}`,
          );
        }
        await database.query(
          index.definition.replace(
            ON_TABLE,
            ` ON "${schema}"."${table}" USING `,
          ),
        );
      }
    }

    // As the tables were before: lastSeenAt indexed, and no room kept.
    async function asBefore(tables: Array<string>): Promise<void> {
      for (const table of tables) {
        await database.query(
          `CREATE INDEX "${DROPPED[table]!}" ON "${schema}"."${table}" ("lastSeenAt")`,
        );
        await setFillfactor(table, null);
      }
    }

    // A report of the cluster at `when`, as the registry takes it.
    async function report(
      when: Date,
      entities: Array<ExtractedEntity> = cluster(),
      reportedEdges: Array<EntityRelationshipEdge> = edges(),
    ): Promise<void> {
      jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(when);
      await InventoryItemService.reconcileEntities({
        projectId: PROJECT_ID,
        entities,
      });
      await InventoryItemRelationshipService.reconcileRelationships({
        projectId: PROJECT_ID,
        edges: reportedEdges,
      });
    }

    /*
     * An hour of reports every five minutes after the first. No vacuum:
     * what keeps a page's room is the reads that prune it as they go.
     */
    async function anHourOfReports(): Promise<
      Array<Record<string, TableCounts>>
    > {
      await report(T0);
      const rounds: Array<Record<string, TableCounts>> = [];
      for (let round: number = 1; round <= 12; round++) {
        rounds.push(
          await writesOf([ITEMS, RELATIONSHIPS], async () => {
            await report(at(5 * round));
          }),
        );
      }
      return rounds;
    }

    function totalOf(
      rounds: Array<Record<string, TableCounts>>,
      table: string,
    ): TableCounts {
      return sum(
        rounds.map((round: Record<string, TableCounts>): TableCounts => {
          return round[table]!;
        }),
      );
    }

    interface StoredLastSeen {
      lastSeenAt: Date | null;
      coarseLastSeenAt: Date | null;
    }

    async function lastSeenOf(
      table: string,
    ): Promise<Map<string, StoredLastSeen>> {
      const keyColumn: string =
        table === ITEMS
          ? `"entityKey"`
          : `"fromEntityKey" || '>' || "toEntityKey"`;
      const stored: Array<{
        key: string;
        lastSeenAt: Date | null;
        coarseLastSeenAt: Date | null;
      }> = await database.query(
        `SELECT ${keyColumn} AS "key", "lastSeenAt", "coarseLastSeenAt"
           FROM "${schema}"."${table}" WHERE "projectId" = $1`,
        [PROJECT_ID.toString()],
      );
      return new Map<string, StoredLastSeen>(
        stored.map(
          (row: {
            key: string;
            lastSeenAt: Date | null;
            coarseLastSeenAt: Date | null;
          }): [string, StoredLastSeen] => {
            return [
              row.key,
              {
                lastSeenAt: row.lastSeenAt ? new Date(row.lastSeenAt) : null,
                coarseLastSeenAt: row.coarseLastSeenAt
                  ? new Date(row.coarseLastSeenAt)
                  : null,
              },
            ];
          },
        ),
      );
    }

    async function everyLastSeen(): Promise<Array<StoredLastSeen>> {
      return [
        ...(await lastSeenOf(ITEMS)).values(),
        ...(await lastSeenOf(RELATIONSHIPS)).values(),
      ];
    }

    // The plan Postgres makes for a statement, as the driver sent it.
    async function planOf(statement: Statement): Promise<Array<PlanNode>> {
      const stored: Array<{ "QUERY PLAN": Array<{ Plan: PlanNode }> }> =
        await database.query(
          `EXPLAIN (FORMAT JSON) ${statement.sql}`,
          statement.params,
        );
      return nodesOf(stored[0]!["QUERY PLAN"][0]!.Plan);
    }

    // The statements that narrow by the coarse copy: their WHERE names it.
    function narrowedByCoarseCopy(sent: Array<Statement>): Array<Statement> {
      return sent.filter((statement: Statement): boolean => {
        return NARROWS_BY_COARSE_COPY.test(statement.sql);
      });
    }

    /*
     * What each read of a table or an index in a plan reads: "<node type> on
     * <index>" or "<node type> of <table>". A subquery scan reads its
     * subquery's rows, whose own scans are listed, and a bitmap heap scan
     * the pages its bitmap index scan found, so neither is one.
     */
    function scansOf(plan: Array<PlanNode>): Array<string> {
      return plan
        .filter((node: PlanNode): boolean => {
          return (
            A_SCAN.test(node["Node Type"]) &&
            node["Node Type"] !== "Bitmap Heap Scan" &&
            Boolean(node["Index Name"] || node["Relation Name"])
          );
        })
        .map((node: PlanNode): string => {
          return node["Index Name"]
            ? `${node["Node Type"]} on ${node["Index Name"]}`
            : `${node["Node Type"]} of ${node["Relation Name"] || ""}`;
        });
    }

    beforeAll(async () => {
      database = new DataSource({
        type: "postgres",
        host:
          process.env["INVENTORY_LAST_SEEN_WRITES_TEST_DATABASE_HOST"] ||
          "localhost",
        port: Number(
          process.env["INVENTORY_LAST_SEEN_WRITES_TEST_DATABASE_PORT"] ||
            "5400",
        ),
        username: process.env["DATABASE_USERNAME"] || "postgres",
        password: process.env["DATABASE_PASSWORD"] || "password",
        database:
          process.env["INVENTORY_LAST_SEEN_WRITES_TEST_DATABASE_NAME"] ||
          process.env["DATABASE_NAME"] ||
          "oneuptimedb",
        entities: Entities,
        schema,
        synchronize: false,
        logging: ["query"],
        logger: recorder,
        // One connection: a statement's counts are flushed before it answers.
        extra: { options: `-c search_path=${schema}`, max: 1 },
      });
      await database.initialize();
      await database.query(`CREATE SCHEMA "${schema}"`);
    });

    beforeEach(async () => {
      for (const level of ["debug", "info", "warn", "error"] as const) {
        jest.spyOn(logger, level).mockImplementation((() => {
          return undefined;
        }) as never);
      }
      jest.spyOn(PostgresAppInstance, "isConnected").mockReturnValue(true);
      jest
        .spyOn(PostgresAppInstance, "getDataSource")
        .mockReturnValue(database);
      // Redis: every reconcile fence is open, so every report reconciles.
      jest.spyOn(GlobalCache, "setStringIfNotExists").mockResolvedValue(true);
      jest.spyOn(GlobalCache, "deleteKey").mockResolvedValue(undefined);
      jest.spyOn(GlobalCache, "getString").mockResolvedValue(null);
      jest.spyOn(GlobalCache, "setString").mockResolvedValue(undefined);

      // Fresh tables for every test: a HOT update needs room on its page.
      for (const table of TABLES) {
        await database.query(`DROP TABLE IF EXISTS "${schema}"."${table}"`);
        await database.query(
          `CREATE TABLE "${schema}"."${table}" (LIKE public."${table}" INCLUDING ALL EXCLUDING INDEXES)`,
        );
        await copyIndexes(table);
        // Vacuum, when it comes, is the test's to say.
        await database.query(
          `ALTER TABLE "${schema}"."${table}" SET (autovacuum_enabled = false)`,
        );
        await setFillfactor(table, await fillfactorOf(table, "public"));
        const columns: Array<{ column_name: string }> = await database.query(
          `SELECT column_name FROM information_schema.columns
            WHERE table_schema = $1 AND table_name = $2 AND is_nullable = 'NO'`,
          [schema, table],
        );
        for (const column of columns) {
          if (!KEPT_NOT_NULL.includes(column.column_name)) {
            await database.query(
              `ALTER TABLE "${schema}"."${table}" ALTER COLUMN "${column.column_name}" DROP NOT NULL`,
            );
          }
        }
      }
      recorder.statements = [];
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

    test("the migrated tables: no index names lastSeenAt, the prune's hold coarseLastSeenAt of discovered rows, and the parts keep half of each page free", async () => {
      for (const table of TABLES) {
        const indexes: Map<string, string> = await indexesOf(table, "public");
        expect(indexes.size).toBeGreaterThan(1);
        for (const [name, definition] of indexes) {
          expect({ name, definition }).toEqual({
            name,
            definition: expect.not.stringContaining('"lastSeenAt"'),
          });
        }
        expect(indexes.has(DROPPED[table]!)).toBe(false);
        expect({
          table,
          fillfactor: await fillfactorOf(table, "public"),
        }).toEqual({ table, fillfactor: FILLFACTOR[table] });
        // The clone the tests write to is the migrated table, indexes and all.
        expect([...(await indexesOf(table)).keys()].sort()).toEqual(
          [...indexes.keys()].sort(),
        );
        expect({
          table,
          fillfactor: await fillfactorOf(table, schema),
        }).toEqual({ table, fillfactor: FILLFACTOR[table] });
      }

      expect((await indexesOf(ITEMS, "public")).get(ITEMS_PRUNE_INDEX)).toBe(
        `CREATE INDEX "${ITEMS_PRUNE_INDEX}" ON public."InventoryItem" USING btree ("entityType", "coarseLastSeenAt") WHERE ((source)::text = 'discovered'::text)`,
      );
      expect(
        (await indexesOf(RELATIONSHIPS, "public")).get(
          RELATIONSHIPS_PRUNE_INDEX,
        ),
      ).toBe(
        `CREATE INDEX "${RELATIONSHIPS_PRUNE_INDEX}" ON public."InventoryItemRelationship" USING btree ("coarseLastSeenAt") WHERE ((source)::text = 'discovered'::text)`,
      );
    });

    test("a report seen again within the day writes lastSeenAt alone, and its bumps are HOT from the first", async () => {
      await report(T0);
      expect((await lastSeenOf(ITEMS)).size).toBe(ROWS);
      expect((await lastSeenOf(RELATIONSHIPS)).size).toBe(EDGES);
      // A row is made with its coarse copy: the prune finds it from the start.
      for (const row of await everyLastSeen()) {
        expect(row).toEqual({ lastSeenAt: T0, coarseLastSeenAt: T0 });
      }

      const written: Record<string, TableCounts> = await writesOf(
        [ITEMS, RELATIONSHIPS],
        async () => {
          await report(at(5));
        },
      );

      expect(written).toEqual({
        [ITEMS]: { updates: ROWS, hot: expect.any(Number) },
        [RELATIONSHIPS]: { updates: EDGES, hot: expect.any(Number) },
      });
      /*
       * The inserts left each page full, so the first bump on a page finds
       * no room on it and moves its row; the room that leaves, once the
       * next read prunes the page, holds the bumps after it (165 of 180
       * items and 306 of 320 relationships HOT, measured).
       */
      expect(written[ITEMS]!.hot / ROWS).toBeGreaterThanOrEqual(0.8);
      expect(written[RELATIONSHIPS]!.hot / EDGES).toBeGreaterThanOrEqual(0.8);
      for (const row of await everyLastSeen()) {
        expect(row).toEqual({ lastSeenAt: at(5), coarseLastSeenAt: T0 });
      }
    });

    test("nearly every bump of an hour of reports every five minutes is HOT; as the tables were before, none was", async () => {
      const migrated: Array<Record<string, TableCounts>> =
        await anHourOfReports();

      // The same hour on the tables as they were.
      for (const table of [ITEMS, RELATIONSHIPS]) {
        await database.query(`TRUNCATE "${schema}"."${table}"`);
      }
      await asBefore([ITEMS, RELATIONSHIPS]);
      const before: Array<Record<string, TableCounts>> =
        await anHourOfReports();

      const described: (
        rounds: Array<Record<string, TableCounts>>,
      ) => string = (rounds: Array<Record<string, TableCounts>>): string => {
        return rounds
          .map((round: Record<string, TableCounts>): string => {
            return `${round[ITEMS]!.hot}/${round[RELATIONSHIPS]!.hot}`;
          })
          .join(" ");
      };
      // eslint-disable-next-line no-console
      console.info(
        `An hour of reports of ${ROWS} items and ${EDGES} relationships every five minutes, no vacuum, items/relationships HOT a round. Migrated: ${described(migrated)}. lastSeenAt indexed: ${described(before)}.`,
      );

      for (const [table, rows] of [
        [ITEMS, ROWS],
        [RELATIONSHIPS, EDGES],
      ] as Array<[string, number]>) {
        // Every row, once a round.
        for (const rounds of [migrated, before]) {
          for (const round of rounds) {
            expect({ table, updates: round[table]!.updates }).toEqual({
              table,
              updates: rows,
            });
          }
        }

        /*
         * A page the inserts filled moves a row or two in the first rounds,
         * and has room from then on: no snapshot older than a bump's old
         * version keeps the page from being pruned, as each round waits for
         * any to end (writesOf). One that autovacuum's analyze of a table of
         * the database took had a round move some rows (28 of 320
         * relationships, once, here).
         */
        expect(
          totalOf(migrated, table).hot / (12 * rows),
        ).toBeGreaterThanOrEqual(0.95);

        // A bump that moves an indexed column writes every index.
        expect(totalOf(before, table)).toEqual({ updates: 12 * rows, hot: 0 });
      }
    });

    test("a day on, coarseLastSeenAt takes one step - the one bump of the day that is not HOT - and the bumps after it are HOT again", async () => {
      // The rows, and the first rounds of bumps, that settle their pages.
      await report(T0);
      await report(at(5));
      await report(at(10));

      // Just short of a day: the coarse copy stays.
      const short: Record<string, TableCounts> = await writesOf(
        [ITEMS, RELATIONSHIPS],
        async () => {
          await report(at(24 * 60 - 1));
        },
      );
      for (const row of await everyLastSeen()) {
        expect(row).toEqual({
          lastSeenAt: at(24 * 60 - 1),
          coarseLastSeenAt: T0,
        });
      }

      // A day on: one step, written with the bump, to the bump's lastSeenAt.
      const step: Record<string, TableCounts> = await writesOf(
        [ITEMS, RELATIONSHIPS],
        async () => {
          await report(at(24 * 60 + 4));
        },
      );
      expect(step).toEqual({
        [ITEMS]: { updates: ROWS, hot: 0 },
        [RELATIONSHIPS]: { updates: EDGES, hot: 0 },
      });
      for (const row of await everyLastSeen()) {
        expect(row).toEqual({
          lastSeenAt: at(24 * 60 + 4),
          coarseLastSeenAt: at(24 * 60 + 4),
        });
      }

      const next: Record<string, TableCounts> = await writesOf(
        [ITEMS, RELATIONSHIPS],
        async () => {
          await report(at(24 * 60 + 9));
        },
      );
      const after: Record<string, TableCounts> = await writesOf(
        [ITEMS, RELATIONSHIPS],
        async () => {
          await report(at(24 * 60 + 14));
        },
      );
      /*
       * Within the day, and the bumps after the step, HOT: all of them just
       * short of the day, and the two rounds after the step (but 7 of 320
       * relationships right after it, measured: like the first bumps after
       * the inserts, each takes a new line pointer on its page, and a page
       * with little room left moves a row).
       */
      for (const [table, rows] of [
        [ITEMS, ROWS],
        [RELATIONSHIPS, EDGES],
      ] as Array<[string, number]>) {
        for (const round of [short, next, after]) {
          expect({ table, updates: round[table]!.updates }).toEqual({
            table,
            updates: rows,
          });
          expect(round[table]!.hot / rows).toBeGreaterThanOrEqual(0.8);
        }
      }
    });

    describe("the prune", () => {
      // Every other project's rows the prune reads past: 20,000 items and edges.
      const OTHERS: number = 20000;
      const NOW: Date = at(10 * 24 * 60);
      // A day's time to live, the shortest the prune has.
      const CUTOFF: Date = new Date(NOW.getTime() - DAY);
      const BEFORE_CUTOFF: Date = new Date(CUTOFF.getTime() - HOUR);
      const AFTER_CUTOFF: Date = new Date(CUTOFF.getTime() + HOUR);
      // Pods 0 to 63 report to the end; 64 on stopped after T0.
      const STILL_REPORTING: number = 0x40;
      const GONE: number = PODS - STILL_REPORTING;

      const stillReportingPods: Set<string> = new Set<string>(
        Array.from({ length: STILL_REPORTING }, (_: unknown, index: number) => {
          return pod(index).entityKey;
        }),
      );

      /*
       * Rows of other projects. Discovered pods and nodes, still reported:
       * seen within five minutes, their coarse copy up to a day before that,
       * so a few of them have a coarse copy before the cutoff, as a day's
       * step leaves them. And pods and nodes mirrored from inventory or made
       * by hand, whose lastSeenAt nothing moves: 200 days old, some with a
       * coarse copy as old, which a bump of telemetry that names them writes.
       */
      async function seedOthers(): Promise<void> {
        await database.query(
          `INSERT INTO "${schema}"."${ITEMS}"
             ("version", "projectId", "entityType", "entityKey", "source",
              "displayName", "lastSeenAt", "coarseLastSeenAt", "isArchived")
           SELECT 1, s."projectId", s."entityType", s."entityKey", s."source",
                  s."entityKey", s."lastSeenAt",
                  CASE WHEN s."source" = $5 THEN
                         s."lastSeenAt" - make_interval(mins => (s.g * 7) % 1440)
                       WHEN s.g % 8 = 3 THEN s."lastSeenAt"
                  END,
                  false
             FROM (SELECT g,
                          ('20000000-0000-4000-8000-' || lpad((g % 500)::text, 12, '0'))::uuid AS "projectId",
                          CASE WHEN (g / 4) % 2 = 0 THEN $1 ELSE $2 END AS "entityType",
                          'f' || lpad(to_hex(g), 15, '0') AS "entityKey",
                          CASE g % 4 WHEN 1 THEN $3 WHEN 3 THEN $4 ELSE $5 END AS "source",
                          CASE WHEN g % 4 IN (1, 3) THEN $6::timestamptz - interval '200 days'
                               ELSE $6::timestamptz - make_interval(secs => g % 300) END AS "lastSeenAt"
                     FROM generate_series(1, ${OTHERS}) g) s`,
          [
            EntityType.KubernetesPod,
            EntityType.KubernetesNode,
            EntitySource.Manual,
            EntitySource.Inventory,
            EntitySource.Discovered,
            NOW,
          ],
        );
        await database.query(
          `INSERT INTO "${schema}"."${RELATIONSHIPS}"
             ("version", "projectId", "fromEntityKey", "toEntityKey",
              "relationshipType", "source", "lastSeenAt", "coarseLastSeenAt")
           SELECT 1, s."projectId", s."fromEntityKey", s."toEntityKey", $1,
                  s."source", s."lastSeenAt",
                  CASE WHEN s."source" = $3 THEN
                         s."lastSeenAt" - make_interval(mins => (s.g * 7) % 1440)
                       WHEN s.g % 8 = 5 THEN s."lastSeenAt"
                  END
             FROM (SELECT g,
                          ('20000000-0000-4000-8000-' || lpad((g % 500)::text, 12, '0'))::uuid AS "projectId",
                          'f' || lpad(to_hex(g), 15, '0') AS "fromEntityKey",
                          'e' || lpad(to_hex(g % 50), 15, '0') AS "toEntityKey",
                          CASE WHEN g % 4 = 1 THEN $2 ELSE $3 END AS "source",
                          CASE WHEN g % 4 = 1 THEN $4::timestamptz - interval '200 days'
                               ELSE $4::timestamptz - make_interval(secs => g % 300) END AS "lastSeenAt"
                     FROM generate_series(1, ${OTHERS}) g) s`,
          [
            EntityRelationshipType.RunsOn,
            EntitySource.Manual,
            EntitySource.Discovered,
            NOW,
          ],
        );
      }

      /*
       * This project's cluster, through the registry's own code: all of it
       * seen at T0, then the pods still reporting, with their nodes,
       * namespaces and edges, an hour before the cutoff - a day on, so their
       * coarse copy steps to then - and an hour after it, within that day,
       * so it stays. They were seen since the cutoff, though their coarse
       * copy is before it: the prune reads them, and must keep them.
       */
      async function seedCluster(): Promise<void> {
        await report(T0);
        for (const when of [BEFORE_CUTOFF, AFTER_CUTOFF]) {
          await report(
            when,
            cluster().filter((entity: ExtractedEntity): boolean => {
              return (
                entity.entityType !== EntityType.KubernetesPod ||
                stillReportingPods.has(entity.entityKey)
              );
            }),
            edges().filter((edge: EntityRelationshipEdge): boolean => {
              return stillReportingPods.has(edge.fromEntityKey);
            }),
          );
        }

        const items: Map<string, StoredLastSeen> = await lastSeenOf(ITEMS);
        for (let index: number = 0; index < PODS; index++) {
          expect(items.get(pod(index).entityKey)).toEqual(
            index < STILL_REPORTING
              ? { lastSeenAt: AFTER_CUTOFF, coarseLastSeenAt: BEFORE_CUTOFF }
              : { lastSeenAt: T0, coarseLastSeenAt: T0 },
          );
        }
      }

      test("deletes exactly the discovered items of its type last seen before the cutoff, reading only the index of the coarse copy", async () => {
        await seedOthers();
        await seedCluster();
        await database.query(`ANALYZE "${schema}"."${ITEMS}"`);

        recorder.statements = [];
        const deleted: number = await InventoryItemService.hardDeleteBy({
          query: getStaleEntitiesQuery({
            entityType: EntityType.KubernetesPod,
            seenBefore: CUTOFF,
          }),
          limit: LIMIT_MAX,
          skip: 0,
          props: { isRoot: true },
        });
        // What the prune sent, before the reads of this test below.
        const sent: Array<Statement> = recorder.statements.slice();

        expect(deleted).toBe(GONE);
        // Of this project's rows: the pods still reporting, its nodes and namespaces.
        const left: Map<string, StoredLastSeen> = await lastSeenOf(ITEMS);
        expect([...left.keys()].sort()).toEqual(
          cluster()
            .filter((entity: ExtractedEntity): boolean => {
              return (
                entity.entityType !== EntityType.KubernetesPod ||
                stillReportingPods.has(entity.entityKey)
              );
            })
            .map((entity: ExtractedEntity): string => {
              return entity.entityKey;
            })
            .sort(),
        );
        // Every other project's row stays: none was seen before the cutoff.
        const others: Array<{ count: number }> = await database.query(
          `SELECT COUNT(*)::int AS "count" FROM "${schema}"."${ITEMS}" WHERE "projectId" <> $1`,
          [PROJECT_ID.toString()],
        );
        expect(others[0]!.count).toBe(OTHERS);

        // The read that found them: the index of the coarse copy, alone.
        const reads: Array<Statement> = narrowedByCoarseCopy(sent).filter(
          (statement: Statement): boolean => {
            return A_SELECT.test(statement.sql.trim());
          },
        );
        expect(reads.length).toBeGreaterThan(0);
        for (const read of reads) {
          expect(scansOf(await planOf(read))).toEqual([
            expect.stringMatching(
              new RegExp(
                `^(Bitmap )?Index (Only )?Scan on ${ITEMS_PRUNE_INDEX}$`,
              ),
            ),
          ]);
        }
      });

      test("deletes exactly the discovered relationships last seen before the cutoff, by the index of their coarse copy", async () => {
        await seedOthers();
        await seedCluster();
        await database.query(`ANALYZE "${schema}"."${RELATIONSHIPS}"`);

        recorder.statements = [];
        const deleted: number =
          await InventoryItemRelationshipService.hardDeleteBy({
            query: getStaleRelationshipsQuery({ seenBefore: CUTOFF }),
            limit: LIMIT_MAX,
            skip: 0,
            props: { isRoot: true },
          });
        const sent: Array<Statement> = recorder.statements.slice();

        expect(deleted).toBe(2 * GONE);
        const left: Map<string, StoredLastSeen> =
          await lastSeenOf(RELATIONSHIPS);
        expect(left.size).toBe(2 * STILL_REPORTING);
        for (const edgeKey of left.keys()) {
          expect(stillReportingPods.has(edgeKey.split(">")[0]!)).toBe(true);
        }
        const others: Array<{ count: number }> = await database.query(
          `SELECT COUNT(*)::int AS "count" FROM "${schema}"."${RELATIONSHIPS}" WHERE "projectId" <> $1`,
          [PROJECT_ID.toString()],
        );
        expect(others[0]!.count).toBe(OTHERS);

        const writes: Array<Statement> = narrowedByCoarseCopy(sent);
        expect(writes.length).toBeGreaterThan(0);
        for (const write of writes) {
          // The DELETE finds its rows by their ids: the primary key, beside the prune's.
          const scans: Array<string> = scansOf(await planOf(write)).filter(
            (scan: string): boolean => {
              return !ON_A_PRIMARY_KEY.test(scan);
            },
          );
          expect(scans).toEqual([
            expect.stringMatching(
              new RegExp(
                `^(Bitmap )?Index (Only )?Scan on ${RELATIONSHIPS_PRUNE_INDEX}$`,
              ),
            ),
          ]);
        }
      });
    });

    test("the backfill writes the discovered rows that were seen and have none, a page at a time, and nothing the second time", async () => {
      await report(T0);
      // As rows were before the column: none has it.
      await database.query(
        `UPDATE "${schema}"."${ITEMS}" SET "coarseLastSeenAt" = NULL`,
      );
      await database.query(
        `UPDATE "${schema}"."${RELATIONSHIPS}" SET "coarseLastSeenAt" = NULL`,
      );
      // A row mirrored from inventory, and one never seen: left alone.
      await database.query(
        `UPDATE "${schema}"."${ITEMS}" SET "source" = $1 WHERE "entityKey" = $2`,
        [EntitySource.Inventory, node(0).entityKey],
      );
      await database.query(
        `UPDATE "${schema}"."${ITEMS}" SET "lastSeenAt" = NULL WHERE "entityKey" = $1`,
        [node(1).entityKey],
      );
      // A bump got to one first.
      await database.query(
        `UPDATE "${schema}"."${ITEMS}" SET "coarseLastSeenAt" = $1 WHERE "entityKey" = $2`,
        [at(3), node(2).entityKey],
      );

      const pages: Array<CoarseLastSeenAtBackfillPage> = [];
      let afterId: string | undefined = undefined;
      for (;;) {
        const page: CoarseLastSeenAtBackfillPage =
          await InventoryItemService.backfillCoarseLastSeenAtPage({
            afterId,
            limit: 50,
          });
        pages.push(page);
        if (page.read < 50 || !page.lastId) {
          break;
        }
        afterId = page.lastId;
      }

      // Of the items: all but the mirrored one, the never-seen one and the bumped one.
      expect(
        pages.map((page: CoarseLastSeenAtBackfillPage): number => {
          return page.written;
        }),
      ).toEqual([50, 50, 50, ROWS - 3 - 150]);
      const items: Map<string, StoredLastSeen> = await lastSeenOf(ITEMS);
      expect(items.get(node(0).entityKey)).toEqual({
        lastSeenAt: T0,
        coarseLastSeenAt: null,
      });
      expect(items.get(node(1).entityKey)).toEqual({
        lastSeenAt: null,
        coarseLastSeenAt: null,
      });
      expect(items.get(node(2).entityKey)).toEqual({
        lastSeenAt: T0,
        coarseLastSeenAt: at(3),
      });
      for (let index: number = 0; index < PODS; index++) {
        expect(items.get(pod(index).entityKey)).toEqual({
          lastSeenAt: T0,
          coarseLastSeenAt: T0,
        });
      }

      const edgePage: CoarseLastSeenAtBackfillPage =
        await InventoryItemRelationshipService.backfillCoarseLastSeenAtPage({
          limit: 1000,
        });
      expect(edgePage).toMatchObject({ read: EDGES, written: EDGES });
      for (const row of (await lastSeenOf(RELATIONSHIPS)).values()) {
        expect(row).toEqual({ lastSeenAt: T0, coarseLastSeenAt: T0 });
      }

      // The second time: nothing left to read, nothing written.
      expect(
        await InventoryItemService.backfillCoarseLastSeenAtPage({
          limit: 1000,
        }),
      ).toEqual({ read: 0, written: 0, lastId: undefined });
      expect(
        await InventoryItemRelationshipService.backfillCoarseLastSeenAtPage({
          limit: 1000,
        }),
      ).toEqual({ read: 0, written: 0, lastId: undefined });
    });

    describe("OpenStackResource", () => {
      const INSTANCES: number = 300;
      const GONE: number = 12;

      function part(
        kind: OpenStackResourceKind,
        externalId: string,
        seenAt: Date,
        overrides: Partial<ParsedOpenStackResource> = {},
      ): ParsedOpenStackResource {
        return {
          kind,
          externalId,
          name: externalId,
          regionName: "RegionOne",
          availabilityZone: "nova",
          hypervisorName: "compute-01",
          openStackProjectId: "8f2c0d6e4b1a4c3e9d7f6a5b4c3d2e1f",
          status: "ACTIVE",
          adminState: null,
          disabledReason: null,
          vcpuCapacity: null,
          vcpuAllocated: 2,
          memoryCapacityBytes: null,
          memoryAllocatedBytes: 4294967296,
          diskCapacityBytes: null,
          diskAllocatedBytes: 42949672960,
          instanceCount: null,
          facts: { flavor: "m1.medium", image: "ubuntu-24.04" },
          lastSeenAt: seenAt,
          ...overrides,
        };
      }

      // Nova's API row, saying when its read vouched for what it listed.
      function novaApi(vouchedAt: Date): ParsedOpenStackResource {
        return part(OpenStackResourceKind.Api, "RegionOne/compute", vouchedAt, {
          name: OpenStackServiceType.Compute,
          hypervisorName: null,
          openStackProjectId: null,
          status: OPENSTACK_SERVICE_STATUS_UP,
          vcpuAllocated: null,
          memoryAllocatedBytes: null,
          diskAllocatedBytes: null,
          facts: {
            vouchedAt: vouchedAt.toISOString(),
            refreshCycleMinutes: 1,
          },
        });
      }

      function instances(
        seenAt: Date,
        count: number,
      ): Array<ParsedOpenStackResource> {
        const all: Array<ParsedOpenStackResource> = [];
        for (let index: number = 0; index < count; index++) {
          all.push(
            part(
              OpenStackResourceKind.Instance,
              `instance-${index.toString().padStart(4, "0")}`,
              seenAt,
            ),
          );
        }
        return all;
      }

      async function scrape(
        seenAt: Date,
        count: number = INSTANCES,
      ): Promise<void> {
        await OpenStackResourceService.bulkUpsert({
          projectId: PROJECT_ID,
          openStackCloudId: CLOUD_ID,
          resources: [novaApi(seenAt), ...instances(seenAt, count)],
        });
      }

      /*
       * An hour of scrapes, each past the touch interval: every part touched
       * in each, all in one statement. No vacuum, as above.
       */
      async function anHourOfScrapes(): Promise<Array<TableCounts>> {
        await scrape(T0);
        const rounds: Array<TableCounts> = [];
        for (let round: number = 1; round <= 10; round++) {
          rounds.push(
            (
              await writesOf([PARTS], async () => {
                await scrape(at(6 * round));
              })
            )[PARTS]!,
          );
        }
        return rounds;
      }

      test("a scrape's touches of the parts it sees unchanged are HOT; without the room the table keeps few were, and as the table was before, none", async () => {
        const migrated: Array<TableCounts> = await anHourOfScrapes();

        /*
         * lastSeenAt in no index, but the default fillfactor: the statement
         * that touches a page's parts finds no room for their new versions,
         * as their old ones keep theirs until it commits.
         */
        await database.query(`TRUNCATE "${schema}"."${PARTS}"`);
        await setFillfactor(PARTS, null);
        const noRoom: Array<TableCounts> = await anHourOfScrapes();

        await database.query(`TRUNCATE "${schema}"."${PARTS}"`);
        await asBefore([PARTS]);
        const before: Array<TableCounts> = await anHourOfScrapes();

        const described: (rounds: Array<TableCounts>) => string = (
          rounds: Array<TableCounts>,
        ): string => {
          return rounds
            .map((round: TableCounts): string => {
              return `${round.hot}`;
            })
            .join(" ");
        };
        // eslint-disable-next-line no-console
        console.info(
          `Ten scrapes of ${INSTANCES} instances and Nova's API row, every part touched in one statement, no vacuum; HOT a scrape. Migrated (fillfactor 50): ${described(migrated)}. Fillfactor 100: ${described(noRoom)}. lastSeenAt indexed: ${described(before)}.`,
        );

        // Every part, once a scrape.
        for (const rounds of [migrated, noRoom, before]) {
          for (const round of rounds) {
            expect(round.updates).toBe(INSTANCES + 1);
          }
        }

        /*
         * Each page has room for a second version of every part on it, so a
         * touch stays on its page from the first scrape (300 of 301, then
         * all, measured), the page pruned of the last scrape's old versions
         * as no older snapshot is held (writesOf).
         */
        expect(
          sum(migrated).hot / sum(migrated).updates,
        ).toBeGreaterThanOrEqual(0.85);
        // Without it, nearly every touch moves its part (99 of 3,010, measured).
        expect(sum(noRoom).hot / sum(noRoom).updates).toBeLessThan(0.25);
        // And with lastSeenAt indexed, every touch writes every index.
        expect(sum(before)).toEqual({ updates: 10 * (INSTANCES + 1), hot: 0 });
      });

      test("the age-out deletes exactly the parts that went, through one of the cloud's own indexes of its kinds", async () => {
        // Other clouds' parts: 20,000 seen within the minute.
        await database.query(
          `INSERT INTO "${schema}"."${PARTS}"
             ("version", "projectId", "openStackCloudId", "kind", "externalId",
              "regionName", "status", "lastSeenAt")
           SELECT 1, ('30000000-0000-4000-8000-' || lpad((g % 40)::text, 12, '0'))::uuid,
                  ('40000000-0000-4000-8000-' || lpad((g % 40)::text, 12, '0'))::uuid,
                  $1, 'other-' || g, 'RegionOne', 'ACTIVE', $2::timestamptz
             FROM generate_series(1, 20000) g`,
          [OpenStackResourceKind.Instance, at(2 * 60)],
        );
        // The cloud's parts; the last GONE stop being listed after the first scrape.
        await scrape(T0);
        await scrape(at(60), INSTANCES - GONE);
        await scrape(at(2 * 60), INSTANCES - GONE);
        await database.query(`ANALYZE "${schema}"."${PARTS}"`);

        recorder.statements = [];
        jest.spyOn(OneUptimeDate, "getCurrentDate").mockReturnValue(at(2 * 60));
        const deleted: number =
          await OpenStackResourceService.deleteStaleForCloud({
            projectId: PROJECT_ID,
            openStackCloudId: CLOUD_ID,
          });

        expect(deleted).toBe(GONE);
        const left: Array<{ externalId: string }> = await database.query(
          `SELECT "externalId" FROM "${schema}"."${PARTS}"
            WHERE "openStackCloudId" = $1 AND "kind" = $2 ORDER BY "externalId"`,
          [CLOUD_ID.toString(), OpenStackResourceKind.Instance],
        );
        expect(left).toHaveLength(INSTANCES - GONE);
        expect(left[left.length - 1]!.externalId).toBe(
          `instance-${(INSTANCES - GONE - 1).toString().padStart(4, "0")}`,
        );

        // Nova's age-out read: one of the cloud's indexes of its kinds, not the table.
        const ageOut: Statement | undefined = recorder.statements.find(
          (statement: Statement): boolean => {
            return (
              statement.sql.includes('DELETE FROM "OpenStackResource"') &&
              statement.sql.includes('"lastSeenAt" < $3') &&
              Array.isArray(statement.params[3]) &&
              (statement.params[3] as Array<string>).includes(
                OpenStackResourceKind.Instance,
              )
            );
          },
        );
        expect(ageOut).toBeDefined();
        const indexes: Map<string, string> = await indexesOf(PARTS);
        const scans: Array<string> = scansOf(await planOf(ageOut!)).filter(
          (scan: string): boolean => {
            return !ON_A_PRIMARY_KEY.test(scan);
          },
        );
        expect(scans.length).toBeGreaterThan(0);
        for (const scan of scans) {
          const indexName: string | undefined = ON_AN_INDEX.exec(scan)?.[1];
          expect({ scan, indexName }).toEqual({
            scan,
            indexName: expect.any(String),
          });
          expect(indexes.get(indexName!)).toMatch(
            /USING btree \("projectId", "openStackCloudId", kind[,)]/,
          );
        }
      });
    });

    test("the coarse step the bump keeps is a day", () => {
      expect(COARSE_LAST_SEEN_STEP_IN_MS).toBe(DAY);
    });
  },
);
