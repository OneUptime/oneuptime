import MonitorTemplateChange from "../../../../Models/DatabaseModels/MonitorTemplateChange";
import NetworkDeviceDiscoveryImport from "../../../../Models/DatabaseModels/NetworkDeviceDiscoveryImport";
import Project from "../../../../Models/DatabaseModels/Project";
import OnlineDdl, {
  OnlineIndex,
} from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { IndexEveryKeyToUser1809189220000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189220000-IndexEveryKeyToUser";
import { IndexWhatCrossProjectSweepsRead1809189230000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189230000-IndexWhatCrossProjectSweepsRead";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import MonitorTemplateChangeService from "../../../../Server/Services/MonitorTemplateChangeService";
import NetworkDeviceDiscoveryImportService from "../../../../Server/Services/NetworkDeviceDiscoveryImportService";
import ProjectService from "../../../../Server/Services/ProjectService";
import InvestigationLimitCatchUp from "../../../../Server/Utils/AI/SRE/InvestigationLimitCatchUp";
import MonitorTemplateChangeRunner from "../../../../Server/Utils/Monitor/MonitorTemplateChangeRunner";
import DiscoveryImportRunner from "../../../../Server/Utils/NetworkDiscovery/DiscoveryImportRunner";
import Includes from "../../../../Types/BaseDatabase/Includes";
import SortOrder from "../../../../Types/BaseDatabase/SortOrder";
import { ACTIVE_MONITOR_TEMPLATE_CHANGE_STATUSES } from "../../../../Types/Monitor/MonitorTemplateChange";
import { ACTIVE_DISCOVERY_IMPORT_STATUSES } from "../../../../Types/NetworkDevice/DiscoveryImport";
import { afterEach, describe, expect, jest, test } from "@jest/globals";
import {
  DefaultNamingStrategy,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";

/*
 * THE SWEEPS THAT READ ACROSS EVERY PROJECT READ AN INDEX OF WHAT THEY LOOK
 * FOR (#12214).
 *
 * Three sweeps read a table with no project: every minute, the template
 * changes and the discovery imports still going (a dead worker's to pick up),
 * and every five minutes the projects whose own daily AI limit stopped
 * OneUptime AI. No index served them: each read the whole of an index that
 * leads with the project, or the whole "Project" table, however few rows it
 * found. IndexWhatCrossProjectSweepsRead builds a partial index of the rows
 * each looks for.
 *
 * Pure SQL-contract assertions against a fake QueryRunner, the models' own
 * declarations, and the reads as the code hands them to its stubbed
 * services; OnlineDdl's steps are recorded as "<step>: <statement>".
 * CrossProjectSweepIndexesPostgres.test.ts runs the reads on Postgres.
 */

const NAMING: DefaultNamingStrategy = new DefaultNamingStrategy();

// What the sweeps of changes and imports look for, as a predicate is: SQL.
const STILL_GOING: string = `"status" IN ('Queued', 'Running') AND "deletedAt" IS NULL`;

// The statuses the predicate names, sorted.
const STATUSES_NAMED: Array<string> = Array.from(
  STILL_GOING.matchAll(/'([^']+)'/g),
)
  .map((match: RegExpMatchArray): string => {
    return match[1]!;
  })
  .sort();

interface Expected {
  model: { new (): unknown };
  table: string;
  columns: Array<string>;
  where: string;
  name: string;
}

const EXPECTED: Array<Expected> = [
  {
    model: MonitorTemplateChange,
    table: "MonitorTemplateChange",
    columns: ["createdAt", "_id"],
    where: STILL_GOING,
    name: "IDX_73d9875e03fdc30119e5e8a4f4",
  },
  {
    model: NetworkDeviceDiscoveryImport,
    table: "NetworkDeviceDiscoveryImport",
    columns: ["createdAt", "_id"],
    where: STILL_GOING,
    name: "IDX_6c47d14df6ebc37a2a381fafda",
  },
  {
    model: Project,
    table: "Project",
    columns: ["aiDailyTokenLimitReachedAt"],
    where: '"aiDailyTokenLimitReachedAt" IS NOT NULL',
    name: "IDX_59e94580098667b693a104cd9a",
  },
  {
    model: Project,
    table: "Project",
    columns: ["aiDailySpendLimitReachedAt"],
    where: '"aiDailySpendLimitReachedAt" IS NOT NULL',
    name: "IDX_79e15d9232cc1d3980dd0337ad",
  },
];

function createIndexOf(expected: Expected): string {
  return `CREATE INDEX "${expected.name}" ON "${expected.table}" (${expected.columns
    .map((column: string): string => {
      return `"${column}"`;
    })
    .join(", ")}) WHERE ${expected.where}`;
}

async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
): Promise<Array<string>> {
  const statements: Array<string> = [];

  for (const step of ["createIndex", "dropIndex"] as const) {
    jest.spyOn(OnlineDdl, step).mockImplementation((async (
      _runner: QueryRunner,
      statement: string,
    ) => {
      statements.push(`${step}: ${statement}`);
    }) as never);
  }

  await run({
    isTransactionActive: false,
    query: (sql: string): Promise<undefined> => {
      statements.push(sql);
      return Promise.resolve(undefined);
    },
  } as unknown as QueryRunner);

  return statements;
}

// What a read hands its service's findBy: what it asks for, and in what order.
interface Read {
  query: Record<string, unknown>;
  sort?: Record<string, SortOrder> | undefined;
}

type FindBy = (read: Read) => Promise<Array<unknown>>;

// The reads the code makes while it runs, its service stubbed to find nothing.
async function readsOf(
  service: unknown,
  run: () => Promise<unknown>,
): Promise<Array<Read>> {
  const findBy: jest.Mock<FindBy> = jest
    .spyOn(service as { findBy: FindBy }, "findBy")
    .mockResolvedValue([]) as unknown as jest.Mock<FindBy>;

  await run();

  return findBy.mock.calls.map((call: Parameters<FindBy>): Read => {
    return call[0];
  });
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("IndexWhatCrossProjectSweepsRead1809189230000", () => {
  test("names each index as TypeORM names it from the model: the drift check finds nothing", () => {
    for (const expected of EXPECTED) {
      expect(
        NAMING.indexName(expected.table, expected.columns, expected.where),
      ).toBe(expected.name);
    }
  });

  test("builds the four online, and nothing else", async () => {
    const migration: IndexWhatCrossProjectSweepsRead1809189230000 =
      new IndexWhatCrossProjectSweepsRead1809189230000();

    expect(migration.transaction).toBe(false);

    expect(
      await statementsOf((runner: QueryRunner) => {
        return migration.up(runner);
      }),
    ).toEqual(
      EXPECTED.map((expected: Expected): string => {
        return `createIndex: ${createIndexOf(expected)}`;
      }),
    );
  });

  test("OnlineDdl reads each as a concurrent build that a run again leaves as it is", () => {
    for (const expected of EXPECTED) {
      const parsed: OnlineIndex = OnlineDdl.parseCreateIndex(
        createIndexOf(expected),
      );

      expect(parsed.name).toBe(expected.name);
      expect(parsed.quotedTable).toBe(`"${expected.table}"`);
      expect(parsed.build).toBe(
        createIndexOf(expected).replace(
          "CREATE INDEX ",
          "CREATE INDEX CONCURRENTLY IF NOT EXISTS ",
        ),
      );
    }
  });

  test("down() drops them, last first, as generated", async () => {
    expect(
      await statementsOf((runner: QueryRunner) => {
        return new IndexWhatCrossProjectSweepsRead1809189230000().down(runner);
      }),
    ).toEqual(
      [...EXPECTED].reverse().map((expected: Expected): string => {
        return `DROP INDEX "public"."${expected.name}"`;
      }),
    );
  });

  test("is registered once, after every migration before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const position: number = registered.indexOf(
      IndexWhatCrossProjectSweepsRead1809189230000,
    );

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === IndexWhatCrossProjectSweepsRead1809189230000;
      }),
    ).toHaveLength(1);
    expect(position).toBeGreaterThan(
      registered.indexOf(IndexEveryKeyToUser1809189220000),
    );
    expect(new IndexWhatCrossProjectSweepsRead1809189230000().name).toBe(
      "IndexWhatCrossProjectSweepsRead1809189230000",
    );

    const TIMESTAMP: RegExp = /(\d{13})$/;
    // Its own, from its name: a renumbering on a rebase moves both.
    const own: number = Number(
      TIMESTAMP.exec(
        new IndexWhatCrossProjectSweepsRead1809189230000().name,
      )![1],
    );

    for (const earlier of registered.slice(0, position)) {
      const timestamp: string | undefined = TIMESTAMP.exec(
        (earlier as { name: string }).name,
      )?.[1];

      if (timestamp) {
        expect(Number(timestamp)).toBeLessThan(own);
      }
    }
  });
});

describe("the models declare what the migration builds", () => {
  test("each index, once, on its model", () => {
    for (const expected of EXPECTED) {
      const declared: Array<IndexMetadataArgs> =
        getMetadataArgsStorage().indices.filter(
          (index: IndexMetadataArgs): boolean => {
            return (
              index.target === expected.model &&
              Array.isArray(index.columns) &&
              JSON.stringify(index.columns) === JSON.stringify(expected.columns)
            );
          },
        );

      expect({
        table: expected.table,
        declared: declared.map((index: IndexMetadataArgs) => {
          return { unique: Boolean(index.unique), where: index.where };
        }),
      }).toEqual({
        table: expected.table,
        declared: [{ unique: false, where: expected.where }],
      });
    }
  });

  /*
   * The predicate spells the statuses out: SQL cannot read the constants. A
   * status added to the ones still going must be added to it too, or the
   * sweep would read a change in it from the whole table again.
   */
  test("the statuses it names are the ones still going, the sweeps' own", () => {
    expect([...ACTIVE_MONITOR_TEMPLATE_CHANGE_STATUSES].sort()).toEqual(
      STATUSES_NAMED,
    );
    expect([...ACTIVE_DISCOVERY_IMPORT_STATUSES].sort()).toEqual(
      STATUSES_NAMED,
    );
  });
});

/*
 * Each index serves a read as the code makes it. A read that asks for rows
 * an index does not hold - another status, or by when a row last changed
 * rather than when it was made - reads the whole table again, and should
 * change the index with it.
 */
describe("the reads the indexes are for ask for what each holds", () => {
  const NOW: Date = new Date("2026-12-04T10:00:00.000Z");

  test("each sweep of what a dead worker left reads the rows still going, of every project, oldest first", async () => {
    const sweeps: Array<[string, unknown, () => Promise<void>]> = [
      [
        "MonitorTemplateChange",
        MonitorTemplateChangeService,
        (): Promise<void> => {
          return MonitorTemplateChangeRunner.sweep(NOW);
        },
      ],
      [
        "NetworkDeviceDiscoveryImport",
        NetworkDeviceDiscoveryImportService,
        (): Promise<void> => {
          return DiscoveryImportRunner.sweep(NOW);
        },
      ],
    ];

    for (const [table, service, sweep] of sweeps) {
      const reads: Array<Read> = await readsOf(service, sweep);

      expect({ table, reads: reads.length }).toEqual({ table, reads: 1 });

      const status: unknown = reads[0]!.query["status"];

      expect({
        table,
        // No project: the sweep is of every one.
        asks: Object.keys(reads[0]!.query).sort(),
        statuses:
          status instanceof Includes
            ? [...status.values].map(String).sort()
            : status,
        order: reads[0]!.sort,
      }).toEqual({
        table,
        asks: ["status", "updatedAt"],
        statuses: STATUSES_NAMED,
        order: { createdAt: SortOrder.Ascending },
      });
    }
  });

  test("the catch-up reads the projects of each limit by that column alone", async () => {
    const reads: Array<Read> = await readsOf(ProjectService, () => {
      return InvestigationLimitCatchUp.getProjectIds();
    });

    expect(
      reads.map((read: Read): Array<string> => {
        return Object.keys(read.query);
      }),
    ).toEqual([["aiDailyTokenLimitReachedAt"], ["aiDailySpendLimitReachedAt"]]);
  });
});
