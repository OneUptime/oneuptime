import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { QueryRunner, getMetadataArgsStorage } from "typeorm";
import { ColumnMetadataArgs } from "typeorm/metadata-args/ColumnMetadataArgs";
import Project from "../../../../Models/DatabaseModels/Project";
import Migrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import { AddTelemetryInsightSwitches1809189540000 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809189540000-AddTelemetryInsightSwitches";
import { TableColumnMetadata } from "../../../../Types/Database/TableColumn";
import TableColumnType from "../../../../Types/Database/TableColumnType";
import {
  TELEMETRY_AI_LANES,
  TELEMETRY_AI_LANE_LIST,
  TelemetryAiLane,
} from "../../../../Types/AI/TelemetryAi";
import Permission from "../../../../Types/Permission";

/*
 * The migration separating read-only telemetry insight discovery from
 * automatic code-fix pull requests across all five telemetry AI lanes
 * (Profiles, Traces, Exceptions, Metrics, Logs):
 *
 *   - Adds five boolean columns (enable*Insights) with NOT NULL DEFAULT true
 *     so every existing and new project sees Insights out of the box without
 *     rewriting existing rows (constant default) and without granting write
 *     or pull-request permission.
 *   - Leaves every existing enableAutomatic*Remediation column untouched
 *     (default false), preserving existing projects' explicit opt-in choices.
 */

const MIGRATIONS_DIR: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "Server",
  "Infrastructure",
  "Postgres",
  "SchemaMigrations",
);

const NAME: string = "AddTelemetryInsightSwitches1809189540000";
const TIMESTAMP: number = 1809189540000;

const COLUMNS: ReadonlyArray<string> = [
  "enableProfileInsights",
  "enableTraceInsights",
  "enableExceptionInsights",
  "enableMetricInsights",
  "enableLogInsights",
];

type MigrationClass = { name: string };

const registeredNames: Array<string> = (
  Migrations as unknown as Array<MigrationClass>
).map((migration: MigrationClass): string => {
  return migration.name;
});

const TIMESTAMP_PATTERN: RegExp = /(\d{13})$/;

function timestampOf(name: string): number | null {
  const stamp: RegExpMatchArray | null = name.match(TIMESTAMP_PATTERN);

  return stamp ? Number(stamp[1]) : null;
}

async function recordQueries(direction: "up" | "down"): Promise<Array<string>> {
  const statements: Array<string> = [];

  const queryRunner: QueryRunner = {
    query: async (statement: string): Promise<Array<unknown>> => {
      statements.push(statement.trim());
      return [];
    },
  } as unknown as QueryRunner;

  await new AddTelemetryInsightSwitches1809189540000()[direction](queryRunner);

  return statements;
}

describe("AddTelemetryInsightSwitches: registration", () => {
  test("its name and its file carry its timestamp", () => {
    expect(new AddTelemetryInsightSwitches1809189540000().name).toBe(NAME);
    expect(
      fs.existsSync(
        path.join(
          MIGRATIONS_DIR,
          `${TIMESTAMP}-AddTelemetryInsightSwitches.ts`,
        ),
      ),
    ).toBe(true);
  });

  test("registered once, after every migration with an earlier timestamp", () => {
    expect(
      registeredNames.filter((name: string): boolean => {
        return name === NAME;
      }),
    ).toEqual([NAME]);

    const index: number = registeredNames.indexOf(NAME);

    for (const name of registeredNames.slice(0, index)) {
      const stamp: number | null = timestampOf(name);

      if (stamp !== null) {
        expect([name, stamp < TIMESTAMP]).toEqual([name, true]);
      }
    }
  });

  test("no other migration file shares its timestamp", () => {
    expect(
      fs.readdirSync(MIGRATIONS_DIR).filter((file: string): boolean => {
        return file.startsWith(`${TIMESTAMP}-`);
      }),
    ).toEqual([`${TIMESTAMP}-AddTelemetryInsightSwitches.ts`]);
  });
});

describe("AddTelemetryInsightSwitches: what it runs", () => {
  test("up() adds all five read-only insight switches to Project, on by default, without rewriting rows", async () => {
    expect(await recordQueries("up")).toEqual(
      COLUMNS.map((column: string): string => {
        return `ALTER TABLE "Project" ADD "${column}" boolean NOT NULL DEFAULT true`;
      }),
    );
  });

  test("down() drops all five switches in reverse order and nothing else", async () => {
    expect(await recordQueries("down")).toEqual(
      [...COLUMNS].reverse().map((column: string): string => {
        return `ALTER TABLE "Project" DROP COLUMN "${column}"`;
      }),
    );
  });
});

describe("AddTelemetryInsightSwitches: the columns the model declares", () => {
  test("every telemetry AI lane maps to one of these insight switch columns and keeps its distinct fix switch column", () => {
    const laneInsightColumns: Array<string> = TELEMETRY_AI_LANE_LIST.map(
      (lane: TelemetryAiLane): string => {
        return TELEMETRY_AI_LANES[lane].insightsSwitchColumn;
      },
    );

    expect([...laneInsightColumns].sort()).toEqual([...COLUMNS].sort());

    for (const lane of TELEMETRY_AI_LANE_LIST) {
      expect(TELEMETRY_AI_LANES[lane].insightsSwitchColumn).not.toBe(
        TELEMETRY_AI_LANES[lane].fixSwitchColumn,
      );
    }
  });

  test("each column is boolean, not null, true by default, and editable by ProjectOwner or ProjectAdmin", () => {
    const project: Project = new Project();

    for (const column of COLUMNS) {
      const declared: ColumnMetadataArgs | undefined =
        getMetadataArgsStorage().columns.find(
          (candidate: ColumnMetadataArgs): boolean => {
            return (
              candidate.target === Project && candidate.propertyName === column
            );
          },
        );

      expect([
        column,
        declared?.options.nullable,
        declared?.options.default,
      ]).toEqual([column, false, true]);

      const metadata: TableColumnMetadata =
        project.getTableColumnMetadata(column);

      expect([
        column,
        metadata.type,
        metadata.required,
        metadata.isDefaultValueColumn,
        metadata.defaultValue,
      ]).toEqual([column, TableColumnType.Boolean, true, true, true]);

      expect(project.getColumnAccessControlFor(column)?.update).toEqual([
        Permission.ProjectOwner,
        Permission.ProjectAdmin,
      ]);
    }
  });
});
