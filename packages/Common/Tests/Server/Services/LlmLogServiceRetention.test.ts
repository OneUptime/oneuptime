import LlmLog from "../../../Models/DatabaseModels/LlmLog";
import Services from "../../../Server/Services/Index";
import LlmLogService, {
  LLM_LOG_CLOUD_RETENTION_IN_DAYS,
  Service as LlmLogServiceClass,
} from "../../../Server/Services/LlmLogService";
import FindBy from "../../../Server/Types/Database/FindBy";
import OlderRowsPurge, {
  OLDER_ROWS_PURGE_BATCH_SIZE,
  OlderRowsPurgeSummary,
} from "../../../Server/Utils/Retention/OlderRowsPurge";
import DeleteBy from "../../../Server/Types/Database/DeleteBy";
import ObjectID from "../../../Types/ObjectID";
import { LogRetentionKind } from "../../../Types/Retention/LogRetention";
import { getJestSpyOn } from "../../Spy";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { Mock } from "jest-mock";
import fs from "fs";
import path from "path";
import { DeleteResult, FindOperator, Repository } from "typeorm";

/*
 * AI Logs retention on OneUptime Cloud (#10828).
 *
 * LlmLogService used to ask for a 3-day Cloud window without being listed in
 * Server/Services/Index.ts, so HardDelete:HardDeleteOlderItemsInDatabase never
 * swept LlmLog at all. It is now listed with a 30-day Cloud window
 * (LLM_LOG_CLOUD_RETENTION_IN_DAYS), so AI Logs outlive postmortems and audits
 * while Postgres stays bounded. A self-hosted server keeps them as long as its
 * master admin sets for run logs (#12202): 90 days unless changed, or Forever.
 */

type MockBillingGlobal = typeof globalThis & {
  __llmLogRetentionTestBillingEnabled?: boolean;
};

jest.mock("../../../Server/EnvironmentConfig", () => {
  const actual: Record<string, unknown> = jest.requireActual(
    "../../../Server/EnvironmentConfig",
  ) as Record<string, unknown>;
  const mocked: Record<string, unknown> = { ...actual };
  const mockGlobal: MockBillingGlobal = globalThis as MockBillingGlobal;
  mockGlobal.__llmLogRetentionTestBillingEnabled = false;

  Object.defineProperty(mocked, "IsBillingEnabled", {
    configurable: true,
    enumerable: true,
    get: (): boolean => {
      return Boolean(mockGlobal.__llmLogRetentionTestBillingEnabled);
    },
  });

  return mocked;
});

function setBillingEnabled(enabled: boolean): void {
  (globalThis as MockBillingGlobal).__llmLogRetentionTestBillingEnabled =
    enabled;
}

interface RetentionQuery {
  createdAt: FindOperator<Date>;
  _id?: FindOperator<Array<string>>;
}

interface RepositoryBoundary {
  rows: Array<LlmLog>;
  find: jest.Spied<LlmLogServiceClass["_findBy"]>;
  deleteRows: Mock<(query: RetentionQuery) => Promise<DeleteResult>>;
}

const NOW: Date = new Date("2026-11-30T12:00:00.000Z");
const DAY_MS: number = 24 * 60 * 60 * 1000;
const CUTOFF: Date = new Date(
  NOW.getTime() - LLM_LOG_CLOUD_RETENTION_IN_DAYS * DAY_MS,
);

function logRow(createdAt: Date): LlmLog {
  const row: LlmLog = new LlmLog();
  row.id = ObjectID.generate();
  row.createdAt = createdAt;
  return row;
}

function queryCutoff(query: RetentionQuery): Date {
  const operator: FindOperator<Date> = query.createdAt;
  expect(Object.keys(query).sort()).toEqual(
    query._id ? ["_id", "createdAt"] : ["createdAt"],
  );
  expect(operator.getSql!("createdAt")).toMatch(/^\(createdAt < :\w+\)$/);
  const cutoff: Date = Object.values(operator.objectLiteralParameters!)[0];
  expect(cutoff).toEqual(CUTOFF);
  return cutoff;
}

function installRepositoryBoundary(
  service: LlmLogServiceClass,
  initialRows: Array<LlmLog>,
): RepositoryBoundary {
  const rows: Array<LlmLog> = [...initialRows];
  // _findBy is private: spied through a view of it, typed as it is.
  const find: jest.Spied<LlmLogServiceClass["_findBy"]> = jest
    .spyOn(
      service as unknown as { _findBy: LlmLogServiceClass["_findBy"] },
      "_findBy",
    )
    .mockImplementation(
      async (
        request: FindBy<LlmLog>,
        includeDeleted?: boolean,
      ): Promise<Array<LlmLog>> => {
        expect(includeDeleted).toBe(true);
        expect(request.props.isRoot).toBe(true);
        expect(request.limit).toBe(OLDER_ROWS_PURGE_BATCH_SIZE);
        expect(request.skip).toBe(0);
        const cutoff: Date = queryCutoff(
          request.query as unknown as RetentionQuery,
        );
        return rows
          .filter((row: LlmLog): boolean => {
            return Boolean(row.createdAt && row.createdAt < cutoff);
          })
          .slice(0, OLDER_ROWS_PURGE_BATCH_SIZE);
      },
    );
  const deleteRows: Mock<(query: RetentionQuery) => Promise<DeleteResult>> =
    jest.fn(async (query: RetentionQuery): Promise<DeleteResult> => {
      const cutoff: Date = queryCutoff(query);
      expect(query._id?.getSql!("id")).toMatch(/^\(id IN \(:\.\.\.\w+\)\)$/);
      const ids: Array<string> = Object.values(
        query._id!.objectLiteralParameters!,
      )[0];
      let affected: number = 0;
      for (let index: number = rows.length - 1; index >= 0; index--) {
        const row: LlmLog = rows[index]!;
        if (
          ids.includes(row.id!.toString()) &&
          row.createdAt &&
          row.createdAt < cutoff
        ) {
          rows.splice(index, 1);
          affected++;
        }
      }
      return { affected, raw: [] };
    });
  getJestSpyOn(service, "getRepository").mockReturnValue({
    delete: deleteRows,
  } as unknown as Repository<LlmLog>);
  return { rows, find, deleteRows };
}

describe("LlmLogService retention (#10828)", () => {
  const realNow: () => Date = OlderRowsPurge.now;

  beforeEach(() => {
    jest.restoreAllMocks();
    OlderRowsPurge.now = (): Date => {
      return NOW;
    };
  });

  afterEach(() => {
    OlderRowsPurge.now = realNow;
    setBillingEnabled(false);
    jest.restoreAllMocks();
  });

  test("is registered in Server/Services/Index.ts so the daily hard-delete job sweeps it", () => {
    expect(Services).toContain(LlmLogService);

    const registry: string = fs.readFileSync(
      path.resolve(__dirname, "../../../Server/Services/Index.ts"),
      "utf8",
    );
    expect(registry).toContain('import LlmLogService from "./LlmLogService";');
    expect(registry).toMatch(/^ {2}LlmLogService,$/m);
  });

  test("on OneUptime Cloud (billing on), sets a 30-day createdAt purge window", () => {
    setBillingEnabled(true);

    const service: LlmLogServiceClass = new LlmLogServiceClass();

    expect(LLM_LOG_CLOUD_RETENTION_IN_DAYS).toBe(30);
    expect(service.hardDeleteItemByColumnName).toBe("createdAt");
    expect(service.hardDeleteItemsOlderThanDays).toBe(30);
    expect(OlderRowsPurge.isPurged(service)).toBe(true);
  });

  test("on self-hosted installs (billing off), sets no purge window and OlderRowsPurge skips it", async () => {
    setBillingEnabled(false);

    const service: LlmLogServiceClass = new LlmLogServiceClass();
    const hardDeleteBy: jest.Spied<typeof service.hardDeleteBy> = jest.spyOn(
      service,
      "hardDeleteBy",
    );

    expect(service.hardDeleteItemByColumnName).toBe("");
    expect(service.hardDeleteItemsOlderThanDays).toBe(0);
    expect(OlderRowsPurge.isPurged(service)).toBe(false);
    // Kept as long as the server's run logs (#12202), which a run hands the purge.
    expect(service.serverLogRetention).toEqual({
      kind: LogRetentionKind.RunLogs,
      columnName: "createdAt",
    });

    const summary: OlderRowsPurgeSummary = await OlderRowsPurge.run({
      services: [service],
    });

    expect(hardDeleteBy).not.toHaveBeenCalled();
    expect(summary).toEqual({
      tables: 0,
      purged: 0,
      purgedTables: [],
      failedTables: 0,
      isCutShort: false,
    });
  });

  test("on self-hosted installs, OlderRowsPurge sweeps rows older than the server's run log length (#12202)", async () => {
    setBillingEnabled(false);

    const service: LlmLogServiceClass = new LlmLogServiceClass();
    const hardDeleteBy: jest.Spied<typeof service.hardDeleteBy> = jest
      .spyOn(service, "hardDeleteBy")
      .mockResolvedValueOnce(4 as never)
      .mockResolvedValue(0 as never);

    const summary: OlderRowsPurgeSummary = await OlderRowsPurge.run({
      services: [service],
      logRetention: {
        [LogRetentionKind.NotificationLogs]: 30,
        [LogRetentionKind.RunLogs]: 90,
      },
    });

    expect(hardDeleteBy).toHaveBeenCalledTimes(2);

    const request: DeleteBy<LlmLog> = hardDeleteBy.mock
      .calls[0]![0] as DeleteBy<LlmLog>;
    const createdAt: FindOperator<Date> = (
      request.query as unknown as RetentionQuery
    ).createdAt;

    expect(Object.values(createdAt.objectLiteralParameters!)[0]).toEqual(
      new Date(NOW.getTime() - 90 * DAY_MS),
    );
    expect(summary.purgedTables).toEqual([{ table: "LlmLog", purged: 4 }]);
  });

  test("on self-hosted installs kept Forever, OlderRowsPurge leaves every row", async () => {
    setBillingEnabled(false);

    const service: LlmLogServiceClass = new LlmLogServiceClass();
    const hardDeleteBy: jest.Spied<typeof service.hardDeleteBy> = jest.spyOn(
      service,
      "hardDeleteBy",
    );

    await OlderRowsPurge.run({
      services: [service],
      logRetention: {
        [LogRetentionKind.NotificationLogs]: 30,
        [LogRetentionKind.RunLogs]: 0,
      },
    });

    expect(hardDeleteBy).not.toHaveBeenCalled();
  });

  test("on OneUptime Cloud, its own 30-day window wins over any server length", () => {
    setBillingEnabled(true);

    const service: LlmLogServiceClass = new LlmLogServiceClass();

    expect(
      OlderRowsPurge.getWindow(service, {
        [LogRetentionKind.RunLogs]: 1095,
      }),
    ).toEqual({ columnName: "createdAt", days: 30 });
  });

  test("on OneUptime Cloud, OlderRowsPurge sweeps rows older than 30 days in 1,000-row batches and keeps newer rows", async () => {
    setBillingEnabled(true);

    const service: LlmLogServiceClass = new LlmLogServiceClass();
    const expiredJustPastCutoff: LlmLog = logRow(
      new Date(CUTOFF.getTime() - 1),
    );
    const expiredOldBacklog: Array<LlmLog> = Array.from(
      { length: OLDER_ROWS_PURGE_BATCH_SIZE },
      (): LlmLog => {
        return logRow(new Date(CUTOFF.getTime() - 15 * DAY_MS));
      },
    );
    const boundaryAtCutoff: LlmLog = logRow(CUTOFF);
    const keptFourDaysOld: LlmLog = logRow(
      new Date(NOW.getTime() - 4 * DAY_MS),
    );
    const keptTwentyNineDaysOld: LlmLog = logRow(
      new Date(NOW.getTime() - 29 * DAY_MS),
    );
    const keptToday: LlmLog = logRow(NOW);

    const retained: Array<LlmLog> = [
      boundaryAtCutoff,
      keptFourDaysOld,
      keptTwentyNineDaysOld,
      keptToday,
    ];

    const database: RepositoryBoundary = installRepositoryBoundary(service, [
      expiredJustPastCutoff,
      ...expiredOldBacklog,
      ...retained,
    ]);

    const summary: OlderRowsPurgeSummary = await OlderRowsPurge.run({
      services: [service],
    });

    expect(database.rows).toEqual(retained);
    expect(database.deleteRows).toHaveBeenCalledTimes(2);
    expect(database.find).toHaveBeenCalledTimes(3);
    expect(summary).toEqual({
      tables: 1,
      purged: OLDER_ROWS_PURGE_BATCH_SIZE + 1,
      purgedTables: [
        { table: "LlmLog", purged: OLDER_ROWS_PURGE_BATCH_SIZE + 1 },
      ],
      failedTables: 0,
      isCutShort: false,
    });
  });
});
