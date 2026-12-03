import TelemetrySourceMapService from "../../../Server/Services/TelemetrySourceMapService";
import DatabaseService from "../../../Server/Services/DatabaseService";
import SourceMapCache from "../../../Server/Utils/Telemetry/SourceMapCache";
import TelemetrySourceMap from "../../../Models/DatabaseModels/TelemetrySourceMap";
import ObjectID from "../../../Types/ObjectID";
import {
  MinifiedStackFrame,
  ResolvedStackFrame,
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
 * #12288, through the read path an exception view takes: the real
 * resolveFramesForService and DatabaseService reads, against a source map
 * table in memory that answers only the columns a read selects, as
 * Postgres does. Opening the same exception twice reads its maps from the
 * table once; a bundle uploaded again (a new row) is read again.
 */

const PROJECT_ID: ObjectID = new ObjectID(
  "12288000-0000-4000-8000-000000000001",
);
const OTHER_PROJECT_ID: ObjectID = new ObjectID(
  "12288000-0000-4000-8000-000000000002",
);
const SERVICE_ID: ObjectID = new ObjectID(
  "12288000-0000-4000-8000-000000000003",
);
const RELEASE: string = "web-4.2.0";

// A real map: column 45 of line 1 is onSelect in src/greet.ts (see SourceMapResolver.test.ts).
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

function storedMap(data: {
  id: string;
  bundlePath: string;
  content: string;
  projectId?: ObjectID;
}): StoredRow {
  return {
    _id: data.id,
    projectId: (data.projectId || PROJECT_ID).toString(),
    serviceId: SERVICE_ID.toString(),
    serviceVersion: RELEASE,
    bundlePath: data.bundlePath,
    content: data.content,
    sizeInBytes: data.content.length,
    createdAt: new Date("2026-12-03T09:00:00.000Z"),
    updatedAt: new Date("2026-12-03T09:00:00.000Z"),
  };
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

const FRAMES: Array<MinifiedStackFrame> = [
  frameOf("main.abc123.js"),
  frameOf("vendor.def456.js"),
  frameOf("main.abc123.js"),
];

let table: InMemoryTable;

// The reads of the table that selected a map's content.
function contentReads(): number {
  return table.repository.find.mock.calls.filter(
    (call: Array<unknown>): boolean => {
      const select: Record<string, unknown> | undefined = (
        call[0] as { select?: Record<string, unknown> }
      ).select;

      return Boolean(select && select["content"]);
    },
  ).length;
}

async function openTheException(): Promise<ResolveStackTraceResult> {
  return TelemetrySourceMapService.resolveFramesForService({
    projectId: PROJECT_ID,
    serviceId: SERVICE_ID,
    serviceVersion: RELEASE,
    frames: FRAMES,
  });
}

beforeEach(() => {
  stubProjectDirectory({});
  SourceMapCache.clear();

  table = useInMemoryTable(
    TelemetrySourceMapService as unknown as DatabaseService<TelemetrySourceMap>,
    [
      storedMap({
        id: "12288000-0000-4000-8000-0000000000a1",
        bundlePath: "assets/main.abc123.js",
        content: mapNaming("onSelect"),
      }),
      storedMap({
        id: "12288000-0000-4000-8000-0000000000a2",
        bundlePath: "assets/vendor.def456.js",
        content: mapNaming("vendorSelect"),
      }),
      // A bundle no frame names: listed, never read.
      storedMap({
        id: "12288000-0000-4000-8000-0000000000a3",
        bundlePath: "assets/admin.f00baa.js",
        content: mapNaming("adminSelect"),
      }),
      // Another project's map of the same bundle: never read for this one.
      storedMap({
        id: "12288000-0000-4000-8000-0000000000a4",
        bundlePath: "assets/main.abc123.js",
        content: mapNaming("otherProjectSelect"),
        projectId: OTHER_PROJECT_ID,
      }),
    ],
    { answersOnlySelectedColumns: true },
  );
});

afterEach(() => {
  jest.restoreAllMocks();
});

describe("an exception opened twice (#12288)", () => {
  test("its maps are read from the table once: the second view reads none, and resolves the same", async () => {
    const first: ResolveStackTraceResult = await openTheException();

    expect(first.resolvedCount).toBe(3);
    expect(
      first.frames.map((frame: ResolvedStackFrame): string | undefined => {
        return frame.originalFunctionName;
      }),
    ).toEqual(["onSelect", "vendorSelect", "onSelect"]);
    expect(first.sourceMapCount).toBe(3);
    // The two maps the frames resolve through, one read each.
    expect(contentReads()).toBe(2);

    const second: ResolveStackTraceResult = await openTheException();

    expect(second).toEqual(first);
    expect(contentReads()).toBe(2);
  });

  test("a bundle uploaded again in between is a new row, and only it is read again", async () => {
    await openTheException();
    expect(contentReads()).toBe(2);

    // replaceSourceMap: the old row deleted, a new one created.
    table.rows = table.rows.filter((row: StoredRow): boolean => {
      return row["_id"] !== "12288000-0000-4000-8000-0000000000a2";
    });
    table.rows.push(
      storedMap({
        id: "12288000-0000-4000-8000-0000000000b2",
        bundlePath: "assets/vendor.def456.js",
        content: mapNaming("vendorSelectUploadedAgain"),
      }),
    );

    const after: ResolveStackTraceResult = await openTheException();

    expect(after.frames[1]!.originalFunctionName).toBe(
      "vendorSelectUploadedAgain",
    );
    expect(after.frames[0]!.originalFunctionName).toBe("onSelect");
    expect(contentReads()).toBe(3);
  });
});
