import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { AddShowRelatedIncidentsOnEpisodesToStatusPage1809348000000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809348000000-AddShowRelatedIncidentsOnEpisodesToStatusPage";
import { AddAlertFlappingAndGroupingControls1809349000000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809349000000-AddAlertFlappingAndGroupingControls";
import { AddAlertEpisodeFlappingIndex1809349010000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809349010000-AddAlertEpisodeFlappingIndex";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import AlertEpisode from "../../../../Models/DatabaseModels/AlertEpisode";
import {
  MigrationInterface,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

const FLAPPING_INDEX_SQL: string = `CREATE INDEX "IDX_d84bc41899fe9bcfd53f60c52e" ON "AlertEpisode" ("projectId", "isFlapping") WHERE "isFlapping" = true AND "deletedAt" IS NULL`;

async function record(
  migration: MigrationInterface,
  direction: "up" | "down",
): Promise<Array<string>> {
  const steps: Array<string> = [];

  const runner: QueryRunner = {
    isTransactionActive: false,
    query: async (sql: string): Promise<void> => {
      steps.push(sql);
    },
  } as unknown as QueryRunner;

  for (const step of ["createIndex", "dropIndex"] as const) {
    jest.spyOn(OnlineDdl, step).mockImplementation((async (
      _runner: QueryRunner,
      statement: string,
    ) => {
      steps.push(`online: ${statement}`);
    }) as never);
  }

  if (direction === "up") {
    await migration.up(runner);
  } else {
    await migration.down(runner);
  }

  return steps;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("AddAlertFlappingAndGroupingControls migrations (#13248)", () => {
  test("are registered in SchemaMigrations/Index in monotonic timestamp order", () => {
    const prevIdx: number = SchemaMigrations.indexOf(
      AddShowRelatedIncidentsOnEpisodesToStatusPage1809348000000,
    );
    const colsIdx: number = SchemaMigrations.indexOf(
      AddAlertFlappingAndGroupingControls1809349000000,
    );
    const indexIdx: number = SchemaMigrations.indexOf(
      AddAlertEpisodeFlappingIndex1809349010000,
    );

    expect(prevIdx).toBeGreaterThan(-1);
    expect(colsIdx).toBeGreaterThan(prevIdx);
    expect(indexIdx).toBeGreaterThan(colsIdx);
  });

  test("column migration adds all AlertGroupingRule and AlertEpisode columns without building indexes", async () => {
    const migration: MigrationInterface =
      new AddAlertFlappingAndGroupingControls1809349000000();

    const upSteps: Array<string> = await record(migration, "up");
    const downSteps: Array<string> = await record(migration, "down");

    expect(upSteps).toHaveLength(11);
    expect(downSteps).toHaveLength(11);
    expect(
      upSteps.every((sql: string) => {
        return !sql.includes("CREATE INDEX");
      }),
    ).toBe(true);
    expect(upSteps.join("\n")).toContain('"monitorType"');
    expect(upSteps.join("\n")).toContain('"groupBySeriesFingerprint"');
    expect(upSteps.join("\n")).toContain('"enableFlappingDetection"');
    expect(upSteps.join("\n")).toContain('"flappingAlertCountThreshold"');
    expect(upSteps.join("\n")).toContain('"flappingWindowMinutes"');
    expect(upSteps.join("\n")).toContain('"flappingCooldownMinutes"');
    expect(upSteps.join("\n")).toContain('"suppressAlertNotifications"');
    expect(upSteps.join("\n")).toContain('"isFlapping"');
    expect(upSteps.join("\n")).toContain('"flappingDetectedAt"');
    expect(upSteps.join("\n")).toContain('"flappingResolvedAt"');
    expect(upSteps.join("\n")).toContain('"reopenCount"');
  });

  test("index migration builds and drops the partial flapping index online outside a transaction", async () => {
    const migration: AddAlertEpisodeFlappingIndex1809349010000 =
      new AddAlertEpisodeFlappingIndex1809349010000();

    expect(migration.transaction).toBe(false);

    const upSteps: Array<string> = await record(migration, "up");
    const downSteps: Array<string> = await record(migration, "down");

    expect(upSteps).toEqual([`online: ${FLAPPING_INDEX_SQL}`]);
    expect(downSteps).toEqual([
      `online: DROP INDEX "public"."IDX_d84bc41899fe9bcfd53f60c52e"`,
    ]);
  });

  test("AlertEpisode declares the matching partial index on (projectId, isFlapping)", () => {
    const indexes: Array<IndexMetadataArgs> =
      getMetadataArgsStorage().indices.filter(
        (idx: IndexMetadataArgs): boolean => {
          return idx.target === AlertEpisode;
        },
      );

    expect(
      indexes.some((idx: IndexMetadataArgs): boolean => {
        return (
          Array.isArray(idx.columns) &&
          idx.columns.join(",") === "projectId,isFlapping" &&
          idx.where === '"isFlapping" = true AND "deletedAt" IS NULL'
        );
      }),
    ).toBe(true);
  });
});
