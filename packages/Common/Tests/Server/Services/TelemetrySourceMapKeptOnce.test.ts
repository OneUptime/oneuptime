import TelemetrySourceMapService from "../../../Server/Services/TelemetrySourceMapService";
import TelemetrySourceMapContentService from "../../../Server/Services/TelemetrySourceMapContentService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import TelemetrySourceMap from "../../../Models/DatabaseModels/TelemetrySourceMap";
import TelemetrySourceMapContent from "../../../Models/DatabaseModels/TelemetrySourceMapContent";
import Service from "../../../Models/DatabaseModels/Service";
import SourceMapCache from "../../../Server/Utils/Telemetry/SourceMapCache";
import SourceMapResolver from "../../../Server/Utils/Telemetry/SourceMapResolver";
import SourceMapStorage from "../../../Server/Utils/Telemetry/SourceMapStorage";
import CreateBy from "../../../Server/Types/Database/CreateBy";
import { OnCreate } from "../../../Server/Types/Database/Hooks";
import LIMIT_MAX from "../../../Types/Database/LimitMax";
import ObjectID from "../../../Types/ObjectID";
import {
  MinifiedStackFrame,
  ResolveStackTraceResult,
} from "../../../Types/Telemetry/SourceMap";
import {
  InMemoryTable,
  StoredRow,
  useInMemoryTable,
} from "../TestingUtils/InMemoryRepository";
import { stubProjectDirectory } from "../TestingUtils/ProjectDirectory";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";

/*
 * A SOURCE MAP'S JSON, KEPT ONCE FOR ITS SERVICE (#12293).
 *
 * Through the real create, delete and read pipelines: the source map
 * table in memory (useInMemoryTable), and the JSON's table in memory too,
 * read through its service and written by the statements
 * TelemetrySourceMapContentService sends (answered here as Postgres
 * answers them; TelemetrySourceMapContentPostgres runs them on Postgres).
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12293000-0000-4000-8000-0000000000f1",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "12293000-0000-4000-8000-0000000000f2",
);

// A real map: column 46 of line 1 is `functionName` in src/greet.ts (see SourceMapResolver.test.ts).
function mapNaming(functionName: string): string {
  return JSON.stringify({
    version: 3,
    file: "main.abc123.js",
    names: ["greet", "name", functionName],
    sources: ["webpack://my-app/./src/greet.ts"],
    sourcesContent: [
      "export function greet(user) {\n  const name = user.name;\n  return `Hello, ${name}!`;\n}\n\nexport function onSelect(item) {\n  return greet(item.owner);\n}",
    ],
    mappings: "AAAgBA,oBACRC,yBAIQC,eACPF",
  });
}

const MAIN_JSON: string = mapNaming("onSelect");
const VENDOR_JSON: string = mapNaming("vendorSelect");

let maps: InMemoryTable;
let contents: InMemoryTable;
// The statements sent to the JSON's table, in order.
let statements: Array<string>;

function same(a: unknown, b: unknown): boolean {
  return String(a).toLowerCase() === String(b).toLowerCase();
}

/*
 * The statements keep and forgetUnnamed send, answered from the tables in
 * memory as Postgres would. `failKeep` fails keep's first statement.
 */
function answerContentStatements(options: { failKeep?: boolean } = {}): void {
  const query: (
    sql: string,
    parameters: Array<unknown>,
  ) => Promise<unknown> = async (
    sql: string,
    parameters: Array<unknown>,
  ): Promise<unknown> => {
    statements.push(sql.split(" ")[0]!);

    if (sql.startsWith('UPDATE "TelemetrySourceMapContent"')) {
      if (options.failKeep) {
        throw new Error("connection terminated unexpectedly");
      }

      const row: StoredRow | undefined = contents.rows.find(
        (stored: StoredRow): boolean => {
          return (
            same(stored["projectId"], parameters[0]) &&
            same(stored["serviceId"], parameters[1]) &&
            stored["contentHash"] === parameters[2]
          );
        },
      );

      if (!row) {
        return [[], 0];
      }

      row["_id"] = parameters[3];
      row["updatedAt"] = new Date();

      return [[{ _id: parameters[3] }], 1];
    }

    if (sql.startsWith('INSERT INTO "TelemetrySourceMapContent"')) {
      const row: StoredRow = {
        _id: parameters[3],
        projectId: parameters[0],
        serviceId: parameters[1],
        contentHash: parameters[2],
        sizeInBytes: parameters[4],
        compressedContent: parameters[5],
        updatedAt: new Date(),
      };

      contents.rows.push(row);
      contents.inserts.push({ ...row });

      return [];
    }

    if (sql.startsWith('SELECT "content"."_id"')) {
      return [];
    }

    if (sql.startsWith('DELETE FROM "TelemetrySourceMapContent"')) {
      const [projectIds, serviceIds, hashes] = parameters as [
        Array<string>,
        Array<string>,
        Array<string>,
      ];
      const deleted: Array<{ _id: unknown }> = [];

      contents.rows = contents.rows.filter((row: StoredRow): boolean => {
        const isNamedHere: boolean = projectIds.some(
          (projectId: string, index: number): boolean => {
            return (
              same(row["projectId"], projectId) &&
              same(row["serviceId"], serviceIds[index]) &&
              row["contentHash"] === hashes[index]
            );
          },
        );
        const isNamedByAMap: boolean = maps.rows.some(
          (map: StoredRow): boolean => {
            return (
              same(map["projectId"], row["projectId"]) &&
              same(map["serviceId"], row["serviceId"]) &&
              map["contentHash"] === row["contentHash"]
            );
          },
        );

        if (isNamedHere && !isNamedByAMap) {
          deleted.push({ _id: row["_id"] });
          contents.deletes.push(String(row["_id"]));
          return false;
        }

        return true;
      });

      return [deleted, deleted.length];
    }

    throw new Error(`Not a statement of the JSON's table: ${sql}`);
  };

  const manager: Record<string, unknown> = { query: query };

  manager["transaction"] = async (
    work: (inside: unknown) => Promise<unknown>,
  ): Promise<unknown> => {
    return await work(manager);
  };

  (contents.repository as unknown as Record<string, unknown>)["manager"] =
    manager;
}

async function upload(data: {
  release: string;
  bundlePath: string;
  content: string;
}): Promise<TelemetrySourceMap> {
  return await TelemetrySourceMapService.replaceSourceMap({
    projectId: PROJECT_ID,
    serviceId: SERVICE_ID,
    serviceVersion: data.release,
    bundlePath: data.bundlePath,
    content: data.content,
  });
}

function mapRowsOf(release: string): Array<StoredRow> {
  return maps.rows.filter((row: StoredRow): boolean => {
    return row["serviceVersion"] === release;
  });
}

function keptHashes(): Array<string> {
  return contents.rows
    .map((row: StoredRow): string => {
      return String(row["contentHash"]);
    })
    .sort();
}

function frameOf(fileName: string): MinifiedStackFrame {
  return {
    functionName: "e.onSelect",
    fileName: `https://shop.example.com/assets/${fileName}`,
    lineNumber: 1,
    columnNumber: 46,
    inApp: true,
  };
}

async function resolve(release: string): Promise<ResolveStackTraceResult> {
  return await TelemetrySourceMapService.resolveFramesForService({
    projectId: PROJECT_ID,
    serviceId: SERVICE_ID,
    serviceVersion: release,
    frames: [frameOf("main.abc123.js"), frameOf("vendor.def456.js")],
  });
}

beforeEach(() => {
  stubProjectDirectory({});
  SourceMapCache.clear();
  statements = [];

  maps = useInMemoryTable(
    TelemetrySourceMapService as unknown as DatabaseService<TelemetrySourceMap>,
    [],
    { answersOnlySelectedColumns: true },
  );
  contents = useInMemoryTable(
    TelemetrySourceMapContentService as unknown as DatabaseService<TelemetrySourceMapContent>,
    [],
    { answersOnlySelectedColumns: true },
  );
  answerContentStatements();
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("an upload (#12293)", () => {
  test("re-uploading an unchanged bundle for a new release adds a source map row, and no JSON: nothing is compressed or inserted again", async () => {
    const compress: ReturnType<typeof jest.spyOn> = jest.spyOn(
      SourceMapStorage,
      "compress",
    );

    await upload({
      release: "4.2.0",
      bundlePath: "assets/main.abc123.js",
      content: MAIN_JSON,
    });

    expect(maps.inserts).toHaveLength(1);
    expect(contents.inserts).toHaveLength(1);
    expect(compress).toHaveBeenCalledTimes(1);

    const keptBefore: StoredRow = { ...contents.rows[0]! };

    await upload({
      release: "4.3.0",
      bundlePath: "assets/main.abc123.js",
      content: MAIN_JSON,
    });

    // A row for the new release, naming the JSON the release before uploaded.
    expect(maps.inserts).toHaveLength(2);
    expect(mapRowsOf("4.3.0")).toHaveLength(1);
    expect(mapRowsOf("4.3.0")[0]!["contentHash"]).toBe(
      SourceMapStorage.hashOf(MAIN_JSON),
    );
    expect(mapRowsOf("4.2.0")[0]!["contentHash"]).toBe(
      SourceMapStorage.hashOf(MAIN_JSON),
    );

    // No JSON added: the one kept is written again, under a new id.
    expect(contents.inserts).toHaveLength(1);
    expect(contents.rows).toHaveLength(1);
    expect(compress).toHaveBeenCalledTimes(1);
    expect(statements).toEqual(["UPDATE", "INSERT", "UPDATE"]);
    expect(contents.rows[0]!["compressedContent"]).toBe(
      keptBefore["compressedContent"],
    );
    expect(contents.rows[0]!["_id"]).not.toBe(keptBefore["_id"]);
  });

  test("the source map row holds the JSON's name and size, not the JSON", async () => {
    const created: TelemetrySourceMap = await upload({
      release: "4.2.0",
      bundlePath: "assets/main.abc123.js",
      content: MAIN_JSON,
    });

    const row: StoredRow = maps.inserts[0]!;

    expect(row["content"]).toBeUndefined();
    expect(row["contentHash"]).toBe(SourceMapStorage.hashOf(MAIN_JSON));
    expect(row["sizeInBytes"]).toBe(Buffer.byteLength(MAIN_JSON, "utf8"));

    // The create hands the map back as it was given.
    expect(created.content).toBe(MAIN_JSON);

    const kept: StoredRow = contents.rows[0]!;

    expect(kept["sizeInBytes"]).toBe(Buffer.byteLength(MAIN_JSON, "utf8"));
    await expect(
      SourceMapStorage.inflate(
        kept["compressedContent"] as Buffer,
        Buffer.byteLength(MAIN_JSON, "utf8"),
      ),
    ).resolves.toBe(MAIN_JSON);
  });

  test("a CI run that uploads a release again keeps its unchanged JSON for the new row: nothing is deleted or compressed again", async () => {
    const compress: ReturnType<typeof jest.spyOn> = jest.spyOn(
      SourceMapStorage,
      "compress",
    );

    await upload({
      release: "4.2.0",
      bundlePath: "assets/main.abc123.js",
      content: MAIN_JSON,
    });
    await upload({
      release: "4.2.0",
      bundlePath: "assets/main.abc123.js",
      content: MAIN_JSON,
    });

    // The bundle's row replaced...
    expect(maps.deletes).toHaveLength(1);
    expect(mapRowsOf("4.2.0")).toHaveLength(1);
    // ...and its JSON kept for the new one, as it was.
    expect(contents.deletes).toHaveLength(0);
    expect(keptHashes()).toEqual([SourceMapStorage.hashOf(MAIN_JSON)]);
    expect(compress).toHaveBeenCalledTimes(1);
  });

  test("a bundle uploaded again with other JSON: the JSON no map names any more goes, once the new row is saved", async () => {
    await upload({
      release: "4.2.0",
      bundlePath: "assets/main.abc123.js",
      content: MAIN_JSON,
    });
    await upload({
      release: "4.2.0",
      bundlePath: "assets/main.abc123.js",
      content: VENDOR_JSON,
    });

    expect(mapRowsOf("4.2.0")).toHaveLength(1);
    expect(keptHashes()).toEqual([SourceMapStorage.hashOf(VENDOR_JSON)]);
  });

  test("a map whose JSON could not be kept is deleted again, and the upload fails", async () => {
    answerContentStatements({ failKeep: true });

    await expect(
      upload({
        release: "4.2.0",
        bundlePath: "assets/main.abc123.js",
        content: MAIN_JSON,
      }),
    ).rejects.toThrow("connection terminated unexpectedly");

    expect(maps.inserts).toHaveLength(1);
    expect(maps.rows).toHaveLength(0);
    expect(contents.rows).toHaveLength(0);
  });
});

describe("a delete (#12293)", () => {
  beforeEach(async () => {
    await upload({
      release: "4.2.0",
      bundlePath: "assets/main.abc123.js",
      content: MAIN_JSON,
    });
    await upload({
      release: "4.3.0",
      bundlePath: "assets/main.abc123.js",
      content: MAIN_JSON,
    });
    await upload({
      release: "4.3.0",
      bundlePath: "assets/vendor.def456.js",
      content: VENDOR_JSON,
    });
  });

  test("deletes the JSON no map names any more, and keeps what another release's map still names", async () => {
    await TelemetrySourceMapService.deleteBy({
      query: {
        projectId: PROJECT_ID,
        serviceVersion: "4.3.0",
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: {
        isRoot: true,
      },
    });

    expect(mapRowsOf("4.3.0")).toHaveLength(0);
    expect(keptHashes()).toEqual([SourceMapStorage.hashOf(MAIN_JSON)]);

    // The last map naming it goes, and so does it.
    await TelemetrySourceMapService.deleteOneById({
      id: new ObjectID(String(mapRowsOf("4.2.0")[0]!["_id"])),
      props: {
        isRoot: true,
      },
    });

    expect(maps.rows).toHaveLength(0);
    expect(keptHashes()).toEqual([]);
  });

  test("a delete of some of the maps a query names deletes the maps it read, and forgets only their JSON", async () => {
    // Two maps of release 4.3.0, one deleted: as the retention purge takes a batch.
    await TelemetrySourceMapService.hardDeleteBy({
      query: {
        projectId: PROJECT_ID,
        serviceVersion: "4.3.0",
      },
      limit: 1,
      skip: 0,
      unordered: true,
      props: {
        isRoot: true,
      },
    });

    const left: Array<StoredRow> = mapRowsOf("4.3.0");

    expect(left).toHaveLength(1);
    expect(maps.deletes).toHaveLength(1);

    // The JSON of the map left, and of release 4.2.0's, is kept.
    expect(keptHashes()).toEqual(
      [SourceMapStorage.hashOf(MAIN_JSON), String(left[0]!["contentHash"])]
        .filter((hash: string, index: number, all: Array<string>): boolean => {
          return all.indexOf(hash) === index;
        })
        .sort(),
    );
  });
});

describe("a read of the JSON (#12293)", () => {
  test("a read that selects a map's JSON gets it, as it did when the row held it", async () => {
    await upload({
      release: "4.2.0",
      bundlePath: "assets/main.abc123.js",
      content: MAIN_JSON,
    });

    // A map uploaded before, which holds its JSON on its row.
    maps.rows.push({
      _id: "12293000-0000-4000-8000-0000000000e1",
      projectId: PROJECT_ID.toString(),
      serviceId: SERVICE_ID.toString(),
      serviceVersion: "4.1.0",
      bundlePath: "assets/main.abc123.js",
      content: VENDOR_JSON,
      sizeInBytes: Buffer.byteLength(VENDOR_JSON, "utf8"),
    });

    const read: Array<TelemetrySourceMap> =
      await TelemetrySourceMapService.findBy({
        query: {
          projectId: PROJECT_ID,
        },
        select: {
          serviceVersion: true,
          content: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    const contentOf: Map<string, string | undefined> = new Map(
      read.map((map: TelemetrySourceMap): [string, string | undefined] => {
        return [map.serviceVersion!, map.content];
      }),
    );

    expect(contentOf.get("4.2.0")).toBe(MAIN_JSON);
    expect(contentOf.get("4.1.0")).toBe(VENDOR_JSON);
  });

  test("a read that does not select the JSON does not read the JSON's table", async () => {
    await upload({
      release: "4.2.0",
      bundlePath: "assets/main.abc123.js",
      content: MAIN_JSON,
    });
    contents.repository.find.mockClear();

    const read: Array<TelemetrySourceMap> =
      await TelemetrySourceMapService.findBy({
        query: {
          projectId: PROJECT_ID,
        },
        select: {
          bundlePath: true,
          sizeInBytes: true,
        },
        limit: LIMIT_MAX,
        skip: 0,
        props: {
          isRoot: true,
        },
      });

    expect(read).toHaveLength(1);
    expect(read[0]!.content).toBeUndefined();
    expect(contents.repository.find).not.toHaveBeenCalled();
  });

  test("the JSON's name is read again as the caller who asked", async () => {
    await upload({
      release: "4.2.0",
      bundlePath: "assets/main.abc123.js",
      content: MAIN_JSON,
    });

    const findBy: ReturnType<typeof jest.spyOn> = jest.spyOn(
      TelemetrySourceMapService,
      "findBy",
    );
    const props: { isRoot: boolean; tenantId: ObjectID } = {
      isRoot: true,
      tenantId: PROJECT_ID,
    };

    await TelemetrySourceMapService.findBy({
      query: {
        projectId: PROJECT_ID,
      },
      select: {
        content: true,
      },
      limit: LIMIT_MAX,
      skip: 0,
      props: props,
    });

    const nameRead: { select: Record<string, unknown>; props: unknown } = findBy
      .mock.calls[1]![0] as never;

    expect(nameRead.select).toEqual({
      _id: true,
      projectId: true,
      serviceId: true,
      contentHash: true,
    });
    expect(nameRead.props).toMatchObject({
      isRoot: true,
      tenantId: PROJECT_ID,
    });
  });
});

describe("resolving frames (#12293)", () => {
  test("through JSON kept once, frames resolve as they did through the JSON on the row", async () => {
    // Uploaded before: the JSON on the rows.
    for (const [bundlePath, content] of [
      ["assets/main.abc123.js", MAIN_JSON],
      ["assets/vendor.def456.js", VENDOR_JSON],
    ] as Array<[string, string]>) {
      maps.rows.push({
        _id: ObjectID.generate().toString(),
        projectId: PROJECT_ID.toString(),
        serviceId: SERVICE_ID.toString(),
        serviceVersion: "4.1.0",
        bundlePath: bundlePath,
        content: content,
        sizeInBytes: Buffer.byteLength(content, "utf8"),
        createdAt: new Date("2026-12-01T09:00:00.000Z"),
        updatedAt: new Date("2026-12-01T09:00:00.000Z"),
      });
    }

    await upload({
      release: "4.2.0",
      bundlePath: "assets/main.abc123.js",
      content: MAIN_JSON,
    });
    await upload({
      release: "4.2.0",
      bundlePath: "assets/vendor.def456.js",
      content: VENDOR_JSON,
    });

    const before: ResolveStackTraceResult = await resolve("4.1.0");
    const now: ResolveStackTraceResult = await resolve("4.2.0");

    expect(before.resolvedCount).toBe(2);
    expect(now).toEqual(before);
  });

  test("releases that uploaded the same JSON read it and parse it once between them", async () => {
    for (const release of ["4.2.0", "4.3.0", "4.4.0"]) {
      await upload({
        release: release,
        bundlePath: "assets/main.abc123.js",
        content: MAIN_JSON,
      });
    }

    const parse: ReturnType<typeof jest.spyOn> = jest.spyOn(
      SourceMapResolver,
      "parseBundle",
    );
    contents.repository.find.mockClear();

    for (const release of ["4.2.0", "4.3.0", "4.4.0"]) {
      const resolved: ResolveStackTraceResult = await resolve(release);

      expect(resolved.frames[0]!.originalFunctionName).toBe("onSelect");
    }

    expect(contents.repository.find).toHaveBeenCalledTimes(1);
    expect(parse).toHaveBeenCalledTimes(1);
  });
});

describe("the create hook (#12293)", () => {
  test("names the JSON by its hash, leaves it off the row, and carries it to the success hook", async () => {
    jest.spyOn(TelemetrySourceMapService, "countBy").mockResolvedValue({
      toNumber: () => {
        return 0;
      },
    } as never);

    const sourceMap: TelemetrySourceMap = new TelemetrySourceMap();
    sourceMap.projectId = PROJECT_ID;
    sourceMap.serviceId = SERVICE_ID;
    sourceMap.serviceVersion = "4.2.0";
    sourceMap.bundlePath = "assets/main.abc123.js";
    sourceMap.content = MAIN_JSON;

    const onCreate: OnCreate<TelemetrySourceMap> = await (
      TelemetrySourceMapService as unknown as {
        onBeforeCreate: (
          createBy: CreateBy<TelemetrySourceMap>,
        ) => Promise<OnCreate<TelemetrySourceMap>>;
      }
    ).onBeforeCreate({ data: sourceMap, props: { isRoot: true } });

    expect(onCreate.createBy.data.contentHash).toBe(
      SourceMapStorage.hashOf(MAIN_JSON),
    );
    expect(onCreate.createBy.data.content).toBeUndefined();
    expect(onCreate.createBy.data.sizeInBytes).toBe(
      Buffer.byteLength(MAIN_JSON, "utf8"),
    );
    expect(onCreate.carryForward).toEqual({
      content: MAIN_JSON,
      serviceId: SERVICE_ID,
    });
  });

  test("a map that names its service by the relation keeps its JSON for that service", async () => {
    jest.spyOn(TelemetrySourceMapService, "countBy").mockResolvedValue({
      toNumber: () => {
        return 0;
      },
    } as never);

    const service: Service = new Service();
    service._id = SERVICE_ID.toString();

    const sourceMap: TelemetrySourceMap = new TelemetrySourceMap();
    sourceMap.projectId = PROJECT_ID;
    sourceMap.service = service;
    sourceMap.serviceVersion = "4.2.0";
    sourceMap.bundlePath = "assets/main.abc123.js";
    sourceMap.content = MAIN_JSON;

    const created: TelemetrySourceMap = await TelemetrySourceMapService.create({
      data: sourceMap,
      props: { isRoot: true },
    });

    expect(created.content).toBe(MAIN_JSON);
    expect(contents.rows).toHaveLength(1);
    expect(same(contents.rows[0]!["serviceId"], SERVICE_ID)).toBe(true);
    expect(contents.rows[0]!["contentHash"]).toBe(
      SourceMapStorage.hashOf(MAIN_JSON),
    );
  });
});
