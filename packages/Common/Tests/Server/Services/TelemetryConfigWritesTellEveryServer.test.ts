import AuditLogService from "../../../Server/Services/AuditLogService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import LogDropFilterService from "../../../Server/Services/LogDropFilterService";
import GlobalCache from "../../../Server/Infrastructure/GlobalCache";
import Redis from "../../../Server/Infrastructure/Redis";
import ModelPermission from "../../../Server/Types/Database/Permissions/Index";
import RuleSetCache from "../../../Server/Utils/Rules/RuleSetCache";
import TelemetryConfigVersions, {
  DEFAULT_PROJECT_VERSION,
  TelemetryConfigKind,
} from "../../../Server/Utils/Telemetry/TelemetryConfigVersions";
import BaseModel from "../../../Models/DatabaseModels/DatabaseBaseModel/DatabaseBaseModel";
import Label from "../../../Models/DatabaseModels/Label";
import LogDropFilter from "../../../Models/DatabaseModels/LogDropFilter";
import LogScrubRule from "../../../Models/DatabaseModels/LogScrubRule";
import TracePipelineProcessor from "../../../Models/DatabaseModels/TracePipelineProcessor";
import DatabaseCommonInteractionProps from "../../../Types/BaseDatabase/DatabaseCommonInteractionProps";
import ObjectID from "../../../Types/ObjectID";
import PositiveNumber from "../../../Types/PositiveNumber";
import { getJestSpyOn } from "../../Spy";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import type { SpyInstance } from "jest-mock";

jest.mock("../../../Server/Utils/Logger");

/*
 * EVERY WRITE OF A PROJECT'S TELEMETRY CONFIGURATION TELLS EVERY SERVER
 * (#12534).
 *
 * Ingest keeps a project's pipelines, processors, drop filters, scrub
 * rules, metric pipeline rules and LLM model prices until a write of them
 * says they changed (TelemetryConfigVersions). Telling it from each
 * service's hooks would miss every write that skips them - an import, a
 * workflow's, OneUptime's own - so it is done where every write goes:
 * DatabaseService hands the row it created, the rows it updated and the
 * rows it deleted to TelemetryConfigVersions once the write is done, and a
 * write that skips the hooks says so too. Pinned here for create, updateBy,
 * deleteBy, hardDeleteBy and the hook-free writes; that a delete of these
 * tables never takes the single-statement path, which reads no rows; and
 * end to end, with Valkey a map: the project's version moves - but not for
 * a drop filter's counts, which every server flushes every few seconds.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "6a000000-0000-4000-8000-00000000d001",
);
const RECORD_ID: string = "6b000000-0000-4000-8000-00000000d001";

interface FakeRepository {
  save: (entity: unknown) => Promise<unknown>;
  find: () => Promise<Array<BaseModel>>;
  update: () => Promise<{ affected: number }>;
  delete: () => Promise<{ affected: number }>;
  createQueryBuilder: () => unknown;
  manager: { query: () => Promise<Array<unknown>> };
}

// A set-based UPDATE that hands back every row it was asked to write.
function updateQueryBuilder(rows: () => Array<BaseModel>): unknown {
  const builder: Record<string, unknown> = {};

  for (const method of ["update", "set", "where", "andWhere", "returning"]) {
    builder[method] = (): unknown => {
      return builder;
    };
  }

  builder["execute"] = async (): Promise<unknown> => {
    return {
      affected: rows().length,
      raw: rows().map((row: BaseModel): { _id: string } => {
        return { _id: row._id!.toString() };
      }),
    };
  };

  return builder;
}

// A service of the model whose database is a list of rows in memory.
function serviceOf<TModel extends BaseModel>(
  model: { new (): TModel },
  rows: Array<TModel> = [],
  options: { saveFails?: boolean } = {},
): DatabaseService<TModel> {
  const service: DatabaseService<TModel> = new DatabaseService<TModel>(model);

  const repository: FakeRepository = {
    save: async (entity: unknown): Promise<unknown> => {
      if (options.saveFails) {
        throw new Error("The database could not write the row");
      }

      const saved: BaseModel = entity as BaseModel;

      if (!saved._id) {
        saved._id = RECORD_ID;
      }

      return saved;
    },
    find: async (): Promise<Array<BaseModel>> => {
      return rows;
    },
    update: async (): Promise<{ affected: number }> => {
      return { affected: rows.length };
    },
    delete: async (): Promise<{ affected: number }> => {
      return { affected: rows.length };
    },
    createQueryBuilder: (): unknown => {
      return updateQueryBuilder((): Array<BaseModel> => {
        return rows;
      });
    },
    manager: {
      query: async (): Promise<Array<unknown>> => {
        return [];
      },
    },
  };

  getJestSpyOn(service, "getRepository").mockReturnValue(repository as never);
  getJestSpyOn(service, "countBy").mockResolvedValue(
    new PositiveNumber(0) as never,
  );
  getJestSpyOn(service, "checkRequiredFields").mockImplementation(((
    data: unknown,
  ) => {
    return data;
  }) as never);
  getJestSpyOn(service, "onTriggerWorkflow").mockResolvedValue(
    undefined as never,
  );
  getJestSpyOn(service, "onTriggerRealtime").mockResolvedValue(
    undefined as never,
  );
  getJestSpyOn(service, "autoOwnerOnCreate").mockResolvedValue(
    undefined as never,
  );
  getJestSpyOn(service, "_findBy").mockResolvedValue(rows as never);
  getJestSpyOn(service, "readRowsShowingImages").mockImplementation((async (
    items: Array<TModel>,
  ) => {
    return items;
  }) as never);
  getJestSpyOn(service, "readRowsDeletedWith").mockResolvedValue([] as never);
  getJestSpyOn(service, "keepRowsCallerMayWrite").mockResolvedValue(
    true as never,
  );
  getJestSpyOn(service, "getRealtimeAccessBeforeDelete").mockResolvedValue(
    new Map() as never,
  );

  return service;
}

function rootProps(
  extra?: Partial<DatabaseCommonInteractionProps>,
): DatabaseCommonInteractionProps {
  return { isRoot: true, tenantId: PROJECT_ID, ...extra };
}

function scrubRule(): LogScrubRule {
  const item: LogScrubRule = new LogScrubRule();
  item.name = "Card numbers";
  item.projectId = PROJECT_ID;
  return item;
}

function storedScrubRule(): LogScrubRule {
  const item: LogScrubRule = scrubRule();
  item._id = RECORD_ID;
  return item;
}

function storedProcessor(): TracePipelineProcessor {
  const item: TracePipelineProcessor = new TracePipelineProcessor();
  item._id = RECORD_ID;
  item.projectId = PROJECT_ID;
  return item;
}

function label(): Label {
  const item: Label = new Label();
  item.name = "production";
  item.color = "#000000" as never;
  item.projectId = PROJECT_ID;
  return item;
}

function projectIdOf(row: unknown): string {
  return String((row as { projectId?: ObjectID }).projectId);
}

beforeEach(() => {
  TelemetryConfigVersions.clear();

  jest
    .spyOn(ModelPermission, "checkDeleteQueryPermission")
    .mockImplementation((async (_type: unknown, query: unknown) => {
      return query;
    }) as never);
  jest
    .spyOn(ModelPermission, "checkUpdatePermissionByModel")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(ModelPermission, "checkUpdateQueryPermissions")
    .mockImplementation((async (_type: unknown, query: unknown) => {
      return query;
    }) as never);
  jest
    .spyOn(AuditLogService, "recordCreate")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(AuditLogService, "recordUpdate")
    .mockResolvedValue(undefined as never);
  jest
    .spyOn(AuditLogService, "recordDelete")
    .mockResolvedValue(undefined as never);
});

afterEach(() => {
  TelemetryConfigVersions.clear();
  jest.restoreAllMocks();
});

describe("a create hands the row it wrote to TelemetryConfigVersions", () => {
  let afterCreate: SpyInstance<typeof TelemetryConfigVersions.afterCreate>;

  beforeEach(() => {
    afterCreate = jest
      .spyOn(TelemetryConfigVersions, "afterCreate")
      .mockResolvedValue(undefined as never);
  });

  test("a scrub rule: its table, and the row with its project", async () => {
    await serviceOf(LogScrubRule).create({
      data: scrubRule(),
      props: rootProps(),
    });

    expect(afterCreate).toHaveBeenCalledTimes(1);
    const handed: { tableName: string | null | undefined; row: unknown } =
      afterCreate.mock.calls[0]![0];
    expect(handed.tableName).toBe("LogScrubRule");
    expect(projectIdOf(handed.row)).toBe(PROJECT_ID.toString());
  });

  test("after the rule cache hears of it: last, once nothing more of it is written", async () => {
    const order: Array<string> = [];

    jest
      .spyOn(RuleSetCache, "afterCreate")
      .mockImplementation(async (): Promise<void> => {
        order.push("rules");
      });
    afterCreate.mockImplementation(async (): Promise<void> => {
      order.push("telemetry configuration");
    });

    await serviceOf(LogScrubRule).create({
      data: scrubRule(),
      props: rootProps(),
    });

    expect(order).toEqual(["rules", "telemetry configuration"]);
  });

  test("a create that skips the hooks tells it too - an import, a workflow's", async () => {
    await serviceOf(LogScrubRule).create({
      data: scrubRule(),
      props: rootProps({ ignoreHooks: true }),
    });

    expect(afterCreate).toHaveBeenCalledTimes(1);
  });

  test("any table is handed over: TelemetryConfigVersions says which are telemetry configuration", async () => {
    await serviceOf(Label).create({ data: label(), props: rootProps() });

    expect(afterCreate).toHaveBeenCalledTimes(1);
    expect(afterCreate.mock.calls[0]![0].tableName).toBe("Label");
  });

  test("a create the database refuses tells it nothing", async () => {
    await expect(
      serviceOf(LogScrubRule, [], { saveFails: true }).create({
        data: scrubRule(),
        props: rootProps(),
      }),
    ).rejects.toThrow();

    expect(afterCreate).not.toHaveBeenCalled();
  });
});

describe("an update hands the rows it wrote, and what it wrote, to TelemetryConfigVersions", () => {
  let afterUpdate: SpyInstance<typeof TelemetryConfigVersions.afterUpdate>;

  beforeEach(() => {
    afterUpdate = jest
      .spyOn(TelemetryConfigVersions, "afterUpdate")
      .mockResolvedValue(undefined as never);
  });

  test("updateBy: the table, the rows with their project, and the columns written", async () => {
    await serviceOf(LogScrubRule, [storedScrubRule()]).updateBy({
      query: { _id: RECORD_ID },
      data: { isEnabled: false },
      limit: 1,
      skip: 0,
      props: rootProps(),
    });

    expect(afterUpdate).toHaveBeenCalledTimes(1);
    const handed: {
      tableName: string | null | undefined;
      rows: Array<unknown>;
      written?: unknown;
    } = afterUpdate.mock.calls[0]![0];
    expect(handed.tableName).toBe("LogScrubRule");
    expect(handed.rows).toHaveLength(1);
    expect(projectIdOf(handed.rows[0])).toBe(PROJECT_ID.toString());
    expect(handed.written).toMatchObject({ isEnabled: false });
  });

  test("an update that skips the hooks tells it too", async () => {
    await serviceOf(LogScrubRule, [storedScrubRule()]).updateOneById({
      id: new ObjectID(RECORD_ID),
      data: { isEnabled: true },
      props: rootProps({ ignoreHooks: true }),
    });

    expect(afterUpdate).toHaveBeenCalledTimes(1);
    expect(afterUpdate.mock.calls[0]![0].rows).toHaveLength(1);
  });
});

describe("a delete hands the rows it deleted to TelemetryConfigVersions", () => {
  let afterDelete: SpyInstance<typeof TelemetryConfigVersions.afterDelete>;

  beforeEach(() => {
    afterDelete = jest
      .spyOn(TelemetryConfigVersions, "afterDelete")
      .mockResolvedValue(undefined as never);
  });

  test("deleteBy: the table, and the rows with their project", async () => {
    await serviceOf(LogScrubRule, [storedScrubRule()]).deleteBy({
      query: { _id: RECORD_ID },
      limit: 1,
      skip: 0,
      props: rootProps(),
    });

    expect(afterDelete).toHaveBeenCalledTimes(1);
    const handed: {
      tableName: string | null | undefined;
      rows: Array<unknown>;
    } = afterDelete.mock.calls[0]![0];
    expect(handed.tableName).toBe("LogScrubRule");
    expect(handed.rows).toHaveLength(1);
    expect(projectIdOf(handed.rows[0])).toBe(PROJECT_ID.toString());
  });

  test("a delete that skips the hooks tells it too", async () => {
    await serviceOf(LogScrubRule, [storedScrubRule()]).deleteBy({
      query: { _id: RECORD_ID },
      limit: 1,
      skip: 0,
      props: rootProps({ ignoreHooks: true }),
    });

    expect(afterDelete).toHaveBeenCalledTimes(1);
  });

  test("hardDeleteBy tells it too: a pipeline's processor", async () => {
    await serviceOf(TracePipelineProcessor, [storedProcessor()]).hardDeleteBy({
      query: { _id: RECORD_ID },
      limit: 1,
      skip: 0,
      props: rootProps(),
    });

    expect(afterDelete).toHaveBeenCalledTimes(1);
    expect(afterDelete.mock.calls[0]![0].tableName).toBe(
      "TracePipelineProcessor",
    );
    expect(afterDelete.mock.calls[0]![0].rows).toHaveLength(1);
  });
});

describe("a delete of these tables reads its rows: never the single statement that reads none", () => {
  type FastPath = (data: {
    deleteBy: unknown;
    skip: number;
    limit: number;
    progress: unknown;
  }) => Promise<number | null>;

  // The root, unordered purge the single statement is for.
  async function tryFastPath(
    service: DatabaseService<BaseModel>,
  ): Promise<number | null> {
    const fastPath: FastPath = (
      service as unknown as { tryDirectHardDeleteFastPath: FastPath }
    ).tryDirectHardDeleteFastPath.bind(service);

    return await fastPath({
      deleteBy: { query: {}, limit: 100, skip: 0, props: { isRoot: true } },
      skip: 0,
      limit: 100,
      progress: {},
    });
  }

  test.each([
    ["LogScrubRule", LogScrubRule],
    ["LogDropFilter", LogDropFilter],
    ["TracePipelineProcessor", TracePipelineProcessor],
  ])("%s", async (_tableName: string, model: { new (): BaseModel }) => {
    // What the path reads once no table rule has turned it down.
    const getTables: SpyInstance<typeof RuleSetCache.getTables> = jest
      .spyOn(RuleSetCache, "getTables")
      .mockReturnValue(null);

    expect(await tryFastPath(new DatabaseService<BaseModel>(model))).toBeNull();
    expect(getTables).not.toHaveBeenCalled();

    // Only because it is telemetry configuration: otherwise it goes on.
    jest.spyOn(TelemetryConfigVersions, "getKindOfTable").mockReturnValue(null);

    expect(await tryFastPath(new DatabaseService<BaseModel>(model))).toBeNull();
    expect(getTables).toHaveBeenCalledTimes(1);
  });
});

describe("end to end, with Valkey a map", () => {
  let redis: Map<string, string>;
  let writes: Array<string>;

  const versionKey: (kind: TelemetryConfigKind) => string = (
    kind: TelemetryConfigKind,
  ): string => {
    return `${TelemetryConfigVersions.PROJECT_VERSION_NAMESPACE}-${kind}:${PROJECT_ID.toString()}`;
  };

  beforeEach(() => {
    redis = new Map<string, string>();
    writes = [];

    jest.spyOn(Redis, "isConnected").mockReturnValue(true);
    jest.spyOn(Redis, "getClient").mockReturnValue(null);
    jest
      .spyOn(GlobalCache, "getString")
      .mockImplementation(
        async (namespace: string, key: string): Promise<string | null> => {
          return redis.get(`${namespace}-${key}`) ?? null;
        },
      );
    jest
      .spyOn(GlobalCache, "setString")
      .mockImplementation(
        async (
          namespace: string,
          key: string,
          value: string,
        ): Promise<void> => {
          writes.push(`${namespace}-${key}`);
          redis.set(`${namespace}-${key}`, value);
        },
      );
    jest
      .spyOn(GlobalCache, "setStrings")
      .mockImplementation(
        async (
          namespace: string,
          entries: Array<{ key: string; value: string }>,
        ): Promise<void> => {
          for (const entry of entries) {
            writes.push(`${namespace}-${entry.key}`);
            redis.set(`${namespace}-${entry.key}`, entry.value);
          }
        },
      );
  });

  test("a scrub rule created, then switched off, then deleted: the project's version moves each time", async () => {
    const kind: TelemetryConfigKind = TelemetryConfigKind.LogScrubRules;
    const versions: Array<string | null> = [
      await TelemetryConfigVersions.getProjectVersion(
        kind,
        PROJECT_ID.toString(),
      ),
    ];

    await serviceOf(LogScrubRule).create({
      data: scrubRule(),
      props: rootProps(),
    });
    versions.push(
      await TelemetryConfigVersions.getProjectVersion(
        kind,
        PROJECT_ID.toString(),
      ),
    );

    await serviceOf(LogScrubRule, [storedScrubRule()]).updateBy({
      query: { _id: RECORD_ID },
      data: { isEnabled: false },
      limit: 1,
      skip: 0,
      props: rootProps(),
    });
    versions.push(
      await TelemetryConfigVersions.getProjectVersion(
        kind,
        PROJECT_ID.toString(),
      ),
    );

    await serviceOf(LogScrubRule, [storedScrubRule()]).deleteBy({
      query: { _id: RECORD_ID },
      limit: 1,
      skip: 0,
      props: rootProps(),
    });
    versions.push(
      await TelemetryConfigVersions.getProjectVersion(
        kind,
        PROJECT_ID.toString(),
      ),
    );

    expect(versions[0]).toBe(DEFAULT_PROJECT_VERSION);
    expect(new Set(versions).size).toBe(4);
    expect(redis.get(versionKey(kind))).toBe(versions[3]);
  });

  describe("a drop filter's hook-free writes", () => {
    const COLUMNS: Record<string, string> = {
      droppedCount: "droppedCount",
      lastDroppedAt: "lastDroppedAt",
      sortOrder: "sortOrder",
    };

    let statements: Array<string>;

    beforeEach(() => {
      statements = [];

      jest.spyOn(LogDropFilterService, "getRepository").mockReturnValue({
        manager: {
          query: async (sql: string): Promise<Array<unknown>> => {
            statements.push(sql);
            return [];
          },
          connection: {
            driver: {
              preparePersistentValue: (value: unknown): unknown => {
                return value;
              },
            },
          },
        },
        metadata: {
          tableName: "LogDropFilter",
          primaryColumns: [{ databaseName: "_id" }],
          updateDateColumn: { databaseName: "updatedAt" },
          findColumnWithPropertyName: (
            propertyName: string,
          ): { databaseName: string } | undefined => {
            return COLUMNS[propertyName]
              ? { databaseName: COLUMNS[propertyName]! }
              : undefined;
          },
        },
      } as never);
    });

    test("its counts, flushed every few seconds by every server, move nothing", async () => {
      await LogDropFilterService.addToDroppedCount({
        id: new ObjectID(RECORD_ID),
        count: 120,
      });

      expect(statements).toHaveLength(1);
      expect(writes).toEqual([]);
    });

    test("a column of its configuration written by id moves every project's", async () => {
      await LogDropFilterService.updateColumnsByIdWithoutHooks({
        id: new ObjectID(RECORD_ID),
        data: { sortOrder: 2 } as never,
      });

      expect(statements).toHaveLength(1);
      expect(writes).toEqual([
        `telemetry-config-generation-${TelemetryConfigKind.LogDropFilters}:*`,
      ]);
    });
  });
});
