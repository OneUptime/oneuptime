import AlertEpisode from "../../../../Models/DatabaseModels/AlertEpisode";
import File from "../../../../Models/DatabaseModels/File";
import IncidentEpisode from "../../../../Models/DatabaseModels/IncidentEpisode";
import MonitorStatusTimeline from "../../../../Models/DatabaseModels/MonitorStatusTimeline";
import PushNotificationLog from "../../../../Models/DatabaseModels/PushNotificationLog";
import RunnerJob from "../../../../Models/DatabaseModels/RunnerJob";
import ScheduledMaintenance from "../../../../Models/DatabaseModels/ScheduledMaintenance";
import StatusPageAnnouncement from "../../../../Models/DatabaseModels/StatusPageAnnouncement";
import StatusPageSubscriber from "../../../../Models/DatabaseModels/StatusPageSubscriber";
import TeamMember from "../../../../Models/DatabaseModels/TeamMember";
import TeamPermission from "../../../../Models/DatabaseModels/TeamPermission";
import User from "../../../../Models/DatabaseModels/User";
import WhatsAppLog from "../../../../Models/DatabaseModels/WhatsAppLog";
import WorkflowLog from "../../../../Models/DatabaseModels/WorkflowLog";
import WorkspaceNotificationLog from "../../../../Models/DatabaseModels/WorkspaceNotificationLog";
import OnlineDdl from "../../../../Server/Infrastructure/Postgres/OnlineDdl";
import { AddScaleCompositeAndPartialIndexes1809188131747 } from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/1809188131747-AddScaleCompositeAndPartialIndexes";
import SchemaMigrations from "../../../../Server/Infrastructure/Postgres/SchemaMigrations/Index";
import {
  DefaultNamingStrategy,
  QueryRunner,
  getMetadataArgsStorage,
} from "typeorm";
import type { IndexMetadataArgs } from "typeorm/metadata-args/IndexMetadataArgs";
import { afterEach, describe, expect, jest, test } from "@jest/globals";

/*
 * SQL-contract and entity-metadata verification for
 * AddScaleCompositeAndPartialIndexes1809188131747 (#11747).
 */

const namingStrategy: DefaultNamingStrategy = new DefaultNamingStrategy();

interface ExpectedIndex {
  model: new () => unknown;
  table: string;
  columns: Array<string>;
  where?: string;
}

const EXPECTED_INDEXES: ReadonlyArray<ExpectedIndex> = [
  { model: File, table: "File", columns: ["projectId"] },
  {
    model: User,
    table: "User",
    columns: ["isMasterAdmin"],
    where: '"isMasterAdmin" = true',
  },
  {
    model: IncidentEpisode,
    table: "IncidentEpisode",
    columns: ["projectId", "currentIncidentStateId"],
  },
  {
    model: IncidentEpisode,
    table: "IncidentEpisode",
    columns: ["projectId", "createdAt"],
  },
  {
    model: AlertEpisode,
    table: "AlertEpisode",
    columns: ["projectId", "currentAlertStateId"],
  },
  {
    model: AlertEpisode,
    table: "AlertEpisode",
    columns: ["projectId", "createdAt"],
  },
  {
    model: ScheduledMaintenance,
    table: "ScheduledMaintenance",
    columns: ["projectId", "createdAt"],
  },
  {
    model: StatusPageAnnouncement,
    table: "StatusPageAnnouncement",
    columns: ["projectId", "createdAt"],
  },
  {
    model: MonitorStatusTimeline,
    table: "MonitorStatusTimeline",
    columns: ["monitorId", "startsAt"],
    where: '"endsAt" IS NULL AND "deletedAt" IS NULL',
  },
  {
    model: WhatsAppLog,
    table: "WhatsAppLog",
    columns: ["projectId", "createdAt"],
  },
  {
    model: PushNotificationLog,
    table: "PushNotificationLog",
    columns: ["projectId", "createdAt"],
  },
  {
    model: WorkspaceNotificationLog,
    table: "WorkspaceNotificationLog",
    columns: ["projectId", "createdAt"],
  },
  {
    model: StatusPageSubscriber,
    table: "StatusPageSubscriber",
    columns: ["statusPageId", "createdAt"],
  },
  {
    model: TeamMember,
    table: "TeamMember",
    columns: ["projectId", "userId"],
    where: '"hasAcceptedInvitation" = false AND "deletedAt" IS NULL',
  },
  {
    model: TeamPermission,
    table: "TeamPermission",
    columns: ["teamId", "projectId"],
  },
  {
    model: WorkflowLog,
    table: "WorkflowLog",
    columns: ["projectId", "createdAt"],
  },
  {
    model: RunnerJob,
    table: "RunnerJob",
    columns: ["createdAt"],
    where: `"runsOnGlobalRunner" = true AND "targetAgentId" IS NULL AND "status" = 'Pending' AND "deletedAt" IS NULL`,
  },
  {
    model: RunnerJob,
    table: "RunnerJob",
    columns: ["projectId", "createdAt"],
    where: `"status" = 'Pending' AND "deletedAt" IS NULL`,
  },
  {
    model: RunnerJob,
    table: "RunnerJob",
    columns: ["targetResourceAiAgentId", "createdAt"],
    where: `"status" = 'Pending' AND "deletedAt" IS NULL`,
  },
  {
    model: RunnerJob,
    table: "RunnerJob",
    columns: ["targetKubernetesAiAgentId", "createdAt"],
    where: `"status" = 'Pending' AND "deletedAt" IS NULL`,
  },
  {
    model: RunnerJob,
    table: "RunnerJob",
    columns: ["targetAgentId", "createdAt"],
    where: `"status" = 'Pending' AND "deletedAt" IS NULL`,
  },
];

async function recordStatements(
  run: (runner: QueryRunner) => Promise<void>,
  isTransactionActive: boolean,
): Promise<Array<string>> {
  const statements: Array<string> = [];

  for (const method of ["createIndex", "dropIndex"] as const) {
    jest.spyOn(OnlineDdl, method).mockImplementation((async (
      _runner: QueryRunner,
      sql: string,
    ) => {
      statements.push(`${method}:${sql}`);
    }) as never);
  }

  await run({
    isTransactionActive,
    query: (sql: string): Promise<undefined> => {
      statements.push(`query:${sql}`);
      return Promise.resolve(undefined);
    },
  } as unknown as QueryRunner);

  return statements;
}

afterEach(() => {
  jest.restoreAllMocks();
});

describe("AddScaleCompositeAndPartialIndexes1809188131747", () => {
  test("runs outside a transaction and builds all 21 indexes online with TypeORM's exact names", async () => {
    const migration: AddScaleCompositeAndPartialIndexes1809188131747 =
      new AddScaleCompositeAndPartialIndexes1809188131747();

    expect(migration.name).toBe(
      "AddScaleCompositeAndPartialIndexes1809188131747",
    );
    expect(migration.transaction).toBe(false);

    const upStatements: Array<string> = await recordStatements(
      (runner: QueryRunner) => {
        return migration.up(runner);
      },
      false,
    );

    expect(upStatements).toHaveLength(EXPECTED_INDEXES.length);

    const expectedUp: Array<string> = EXPECTED_INDEXES.map(
      (idx: ExpectedIndex): string => {
        const name: string = namingStrategy.indexName(
          idx.table,
          idx.columns,
          idx.where,
        );
        const cols: string = idx.columns
          .map((c: string): string => {
            return `"${c}"`;
          })
          .join(", ");

        return idx.where
          ? `createIndex:CREATE INDEX "${name}" ON "${idx.table}" (${cols}) WHERE ${idx.where}`
          : `createIndex:CREATE INDEX "${name}" ON "${idx.table}" (${cols}) `;
      },
    );

    expect(upStatements).toEqual(expectedUp);
  });

  test("down() drops all 21 indexes online in reverse order", async () => {
    const migration: AddScaleCompositeAndPartialIndexes1809188131747 =
      new AddScaleCompositeAndPartialIndexes1809188131747();

    const downStatements: Array<string> = await recordStatements(
      (runner: QueryRunner) => {
        return migration.down(runner);
      },
      true,
    );

    const expectedDown: Array<string> = [...EXPECTED_INDEXES]
      .reverse()
      .map((idx: ExpectedIndex): string => {
        const name: string = namingStrategy.indexName(
          idx.table,
          idx.columns,
          idx.where,
        );
        return `dropIndex:DROP INDEX "public"."${name}"`;
      });

    expect(downStatements).toEqual(expectedDown);
  });

  test("every entity declares its matching @Index metadata and MonitorStatusTimeline has no duplicate (monitorId, startsAt)", () => {
    const allIndices: Array<IndexMetadataArgs> =
      getMetadataArgsStorage().indices;

    for (const expected of EXPECTED_INDEXES) {
      const matching: Array<IndexMetadataArgs> = allIndices.filter(
        (idx: IndexMetadataArgs): boolean => {
          return (
            idx.target === expected.model &&
            Array.isArray(idx.columns) &&
            JSON.stringify(idx.columns) === JSON.stringify(expected.columns) &&
            (idx.where || undefined) === expected.where
          );
        },
      );

      expect(matching).toHaveLength(1);
    }

    // Duplicate @Index(["monitorId", "startsAt"]) on MonitorStatusTimeline was removed.
    const unconditionalMonitorTimeline: Array<IndexMetadataArgs> =
      allIndices.filter((idx: IndexMetadataArgs): boolean => {
        return (
          idx.target === MonitorStatusTimeline &&
          Array.isArray(idx.columns) &&
          JSON.stringify(idx.columns) ===
            JSON.stringify(["monitorId", "startsAt"]) &&
          !idx.where
        );
      });
    expect(unconditionalMonitorTimeline).toHaveLength(1);
  });

  test("is registered once in SchemaMigrations/Index.ts", () => {
    const registered: Array<unknown> = SchemaMigrations as Array<unknown>;

    expect(
      registered.filter((candidate: unknown): boolean => {
        return candidate === AddScaleCompositeAndPartialIndexes1809188131747;
      }),
    ).toHaveLength(1);
  });
});
