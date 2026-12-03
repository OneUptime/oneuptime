import MonitorProbe from "../../../../Models/DatabaseModels/MonitorProbe";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { DropMonitorProbeMonitorProjectIndex1809188600000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188600000-DropMonitorProbeMonitorProjectIndex";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import {
  DefaultNamingStrategy,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * MONITORPROBE'S ("monitorId", "projectId") INDEX GOES (issue #12208).
 *
 * Every probe claim moves a monitor probe's "nextPingAt", which is indexed,
 * so no claim is a HOT update: each one writes a new entry into every index
 * on the table. ("monitorId", "projectId") led with the column
 * ("monitorId", "probeId") leads with, and a monitor has a row for each of
 * its probes - a handful - so it served no read the other does not: by the
 * monitor, within its project or not, and the ON DELETE CASCADE of a
 * monitor. It cost every claim one of its five index writes. The migration
 * drops it online (DROP INDEX CONCURRENTLY through OnlineDdl), outside a
 * transaction: probes claim and store results on this table all the time.
 *
 * Pure SQL-contract assertions against a fake QueryRunner; OnlineDdl's own
 * steps are recorded as "online: <statement>". The index's name is worked
 * out with TypeORM's own naming strategy, so the drift check finds nothing
 * to change. DropMonitorProbeMonitorProjectIndexPostgres.test.ts reads the
 * claim's writes and the reads' plans on Postgres.
 */

const MONITOR_AND_PROJECT: string = new DefaultNamingStrategy().indexName(
  "MonitorProbe",
  ["monitorId", "projectId"],
);

async function statementsOf(
  run: (runner: QueryRunner) => Promise<void>,
  options: { isTransactionActive: boolean },
): Promise<Array<string>> {
  const statements: Array<string> = [];

  for (const step of ["createIndex", "dropIndex"] as const) {
    jest.spyOn(OnlineDdl, step).mockImplementation((async (
      _runner: QueryRunner,
      statement: string,
    ) => {
      statements.push(`online: ${statement}`);
    }) as never);
  }

  await run({
    isTransactionActive: options.isTransactionActive,
    query: (sql: string): Promise<undefined> => {
      statements.push(sql);
      return Promise.resolve(undefined);
    },
  } as unknown as QueryRunner);

  return statements;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("DropMonitorProbeMonitorProjectIndex1809188600000", () => {
  test("the index it drops is the one TypeORM named for (monitorId, projectId)", () => {
    expect(MONITOR_AND_PROJECT).toBe("IDX_ac648c5f1961bc1d5ec1ba21bd");
  });

  test("drops it online, outside a transaction - and nothing else", async () => {
    const migration: DropMonitorProbeMonitorProjectIndex1809188600000 =
      new DropMonitorProbeMonitorProjectIndex1809188600000();

    expect(migration.transaction).toBe(false);
    expect(
      await statementsOf(
        (runner: QueryRunner) => {
          return migration.up(runner);
        },
        { isTransactionActive: false },
      ),
    ).toEqual([`online: DROP INDEX "public"."${MONITOR_AND_PROJECT}"`]);
  });

  test("down() builds it again as the generator wrote it, in the transaction TypeORM reverts in", async () => {
    expect(
      await statementsOf(
        (runner: QueryRunner) => {
          return new DropMonitorProbeMonitorProjectIndex1809188600000().down(
            runner,
          );
        },
        { isTransactionActive: true },
      ),
    ).toEqual([
      `CREATE INDEX "${MONITOR_AND_PROJECT}" ON "MonitorProbe" ("monitorId", "projectId") `,
    ]);
  });

  test("is registered once, after every migration before it, and named for its class", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;
    const position: number = registered.indexOf(
      DropMonitorProbeMonitorProjectIndex1809188600000,
    );

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === DropMonitorProbeMonitorProjectIndex1809188600000;
      }),
    ).toHaveLength(1);
    expect(new DropMonitorProbeMonitorProjectIndex1809188600000().name).toBe(
      "DropMonitorProbeMonitorProjectIndex1809188600000",
    );

    const TIMESTAMP: RegExp = /(\d{13})$/;
    // Its own, from its name: a renumbering on a rebase moves both.
    const own: number = Number(
      TIMESTAMP.exec(
        new DropMonitorProbeMonitorProjectIndex1809188600000().name,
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

describe("the MonitorProbe model leaves it out", () => {
  function declared(): Array<Array<string>> {
    return getMetadataArgsStorage()
      .indices.filter((index: IndexMetadataArgs): boolean => {
        return index.target === MonitorProbe;
      })
      .map((index: IndexMetadataArgs): Array<string> => {
        if (!Array.isArray(index.columns)) {
          throw new Error(
            "A MonitorProbe index declares its columns as a function; list them.",
          );
        }
        return index.columns as Array<string>;
      });
  }

  test("no index leads with (monitorId, projectId), and (monitorId, probeId) still leads with the monitor", () => {
    const indexes: Array<string> = declared().map(
      (columns: Array<string>): string => {
        return columns.join(", ");
      },
    );

    expect(indexes).not.toContain("monitorId, projectId");
    expect(indexes).toContain("monitorId, probeId");
    expect(
      indexes.filter((columns: string): boolean => {
        return columns.startsWith("monitorId");
      }),
    ).toEqual(["monitorId, probeId"]);
  });
});
