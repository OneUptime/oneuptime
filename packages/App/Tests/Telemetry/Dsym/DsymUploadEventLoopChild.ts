import {
  ExpressRequest,
  ExpressResponse,
  NextFunction,
} from "Common/Server/Utils/Express";
import {
  LARGEST_LIMIT,
  SeededRandom,
  seededRandom,
  shuffled,
} from "Common/Tests/Helpers/SeededRandom";
import {
  APP_UUID,
  CODE,
  CPU_SUBTYPE_ARM64_ALL,
  CPU_TYPE_ARM64,
  FRAMEWORK_UUID,
  MachOLayout,
  TEXT_BASE,
  buildMachOLayout,
  buildZip,
  dsymBundleEntries,
  writeUInt32,
  writeUInt64,
} from "Common/Tests/Server/Utils/Telemetry/AppleDebugSymbols/MachOFixtures";
import { JSONObject } from "Common/Types/JSON";
import ObjectID from "Common/Types/ObjectID";
import { countStoredAppleSymbols } from "Common/Utils/Telemetry/AppleSymbols";
import TelemetryDsym from "Common/Models/DatabaseModels/TelemetryDsym";
import Module from "module";

/*
 * The process DsymUploadEventLoop.test.ts measures in: an upload of an app
 * and one of its frameworks, read by the route's handler while a timer
 * ticks every 2 ms on this thread, and then read on this thread, as the
 * route read it before. Run from the App package as the containers load the
 * code (ts-node, transpile only), with the two binaries' function counts:
 *
 *   node --require ts-node/register DsymUploadEventLoopChild.ts 150000 50000
 *
 * It prints one line, RESULTS_PREFIX and what it measured as JSON, and
 * exits: modules the handler loads leave connections open.
 *
 * The route's response, its logger, its spans and the store are stood in
 * for, as the test stood in for them with jest.mock: each module is put in
 * require's cache before the handler's module loads it.
 */

const RESULTS_PREFIX: string = "DSYM_UPLOAD_EVENT_LOOP ";

const MIB: number = 1024 * 1024;

/*
 * Debug information as a DWARF file holds it: its tags and attributes'
 * names, over and over, among addresses and offsets. It deflates about as
 * a dSYM's does, to a fifth.
 */
const DEBUG_INFO: string =
  "DW_TAG_subprogram\0DW_AT_name\0DW_AT_low_pc\0DW_AT_high_pc\0DW_AT_decl_file\0";

export interface DsymUploadEventLoopMeasurement {
  // This thread's longest stretch of CPU without a timer's turn, in ms.
  whileUploaded: number;
  whileReadHere: number;
  // What the handler did: its responses, the dSYMs they list, and any error.
  responses: number;
  dsyms: Array<string>;
  nextCalledWith: string | null;
}

/*
 * A dSYM's DWARF file of `functions` functions, in __text, their symbols in
 * an order of their own (as a linker writes them), and debug information
 * after them up to `bytes`.
 */
function largeDwarf(data: {
  uuid: string;
  functions: number;
  bytes: number;
  random: SeededRandom;
}): Buffer {
  const layout: MachOLayout = buildMachOLayout({
    cpuType: CPU_TYPE_ARM64,
    cpuSubtype: CPU_SUBTYPE_ARM64_ALL,
    uuid: data.uuid,
    segments: [
      { name: "__PAGEZERO", address: 0, size: TEXT_BASE, sections: [] },
      {
        name: "__TEXT",
        address: TEXT_BASE,
        size: 0x4000 + data.functions * 16,
        sections: [
          {
            name: "__text",
            address: TEXT_BASE + 0x4000,
            size: data.functions * 16,
            flags: CODE,
          },
        ],
      },
    ],
    symbols: [],
  });

  const names: Array<Buffer> = [Buffer.from(" \0", "latin1")];
  const nameOffsets: Array<number> = [];
  let stringsLength: number = 2;

  for (let index: number = 0; index < data.functions; index++) {
    const name: Buffer = Buffer.from(
      `_$s5MyApp${index}C18CartViewControllerC8checkout${index % 977}yyF\0`,
      "latin1",
    );

    nameOffsets.push(stringsLength);
    names.push(name);
    stringsLength += name.length;
  }

  const strings: Buffer = Buffer.concat(names as Array<Uint8Array>);
  const table: Buffer = Buffer.alloc(data.functions * 16);
  const order: Array<number> = shuffled(
    Array.from({ length: data.functions }, (_: unknown, index: number) => {
      return index;
    }),
    data.random,
  );

  order.forEach((symbol: number, place: number): void => {
    const entry: number = place * 16;

    table.writeUInt32LE(nameOffsets[symbol]!, entry);
    // N_SECT | N_EXT, in __text.
    table[entry + 4] = 0x0f;
    table[entry + 5] = 1;
    writeUInt64(table, entry + 8, TEXT_BASE + 0x4000 + symbol * 16, false);
  });

  const head: Buffer = Buffer.concat([
    layout.bytes,
    table,
    strings,
  ] as Array<Uint8Array>);
  const symtab: number = layout.symtabCommandOffset;

  writeUInt32(head, symtab + 8, layout.bytes.length, false);
  writeUInt32(head, symtab + 12, data.functions, false);
  writeUInt32(head, symtab + 16, layout.bytes.length + table.length, false);
  writeUInt32(head, symtab + 20, strings.length, false);

  const debugInfo: Buffer = Buffer.alloc(Math.max(0, data.bytes - head.length));

  debugInfo.fill(DEBUG_INFO, "latin1");

  for (let offset: number = 0; offset + 64 <= debugInfo.length; offset += 64) {
    debugInfo.writeUInt32LE(data.random(LARGEST_LIMIT), offset + 52);
    debugInfo.writeUInt32LE(data.random(LARGEST_LIMIT), offset + 56);
    debugInfo.writeUInt32LE(data.random(LARGEST_LIMIT), offset + 60);
  }

  return Buffer.concat([head, debugInfo] as Array<Uint8Array>);
}

// The two dSYMs, zipped as App Store Connect gives them: 48 MiB of DWARF.
function largeUpload(data: {
  appFunctions: number;
  frameworkFunctions: number;
}): Buffer {
  const random: SeededRandom = seededRandom(12289);

  return buildZip([
    ...dsymBundleEntries({
      bundle: "MyApp.app.dSYM",
      binary: "MyApp",
      dwarf: largeDwarf({
        uuid: APP_UUID,
        functions: data.appFunctions,
        bytes: 32 * MIB,
        random: random,
      }),
    }),
    ...dsymBundleEntries({
      bundle: "CartKit.framework.dSYM",
      binary: "CartKit",
      dwarf: largeDwarf({
        uuid: FRAMEWORK_UUID,
        functions: data.frameworkFunctions,
        bytes: 16 * MIB,
        random: random,
      }),
    }),
  ]);
}

// The CPU time this thread has used, in milliseconds: its own, not the upload thread's.
function threadCpuNow(): number {
  const usage: NodeJS.CpuUsage = process.threadCpuUsage();

  return (usage.user + usage.system) / 1000;
}

/*
 * The most CPU time this thread spent without running a 2 ms timer, while
 * `run` ran: its longest synchronous step. Time it spent waiting for a
 * core is not counted.
 */
async function longestBusyStretchWhile(
  run: () => Promise<void> | void,
): Promise<number> {
  let last: number = threadCpuNow();
  let longest: number = 0;
  const ticker: NodeJS.Timeout = setInterval((): void => {
    const now: number = threadCpuNow();

    longest = Math.max(longest, now - last);
    last = now;
  }, 2);

  try {
    await run();
  } finally {
    clearInterval(ticker);
  }

  return Math.max(longest, threadCpuNow() - last);
}

// What loads `request` from here on gets `exports`, and the module is never read.
function standIn(request: string, exports: JSONObject): void {
  const filename: string = require.resolve(request);
  const standing: Module = new Module(filename);

  standing.filename = filename;
  standing.loaded = true;
  standing.exports = exports;
  require.cache[filename] = standing as unknown as NodeJS.Module;
}

function doNothing(): void {
  // A logger's call, a span's decorator: nothing here.
}

async function measure(): Promise<DsymUploadEventLoopMeasurement> {
  const responses: Array<JSONObject> = [];

  standIn("Common/Server/Utils/Response", {
    __esModule: true,
    default: {
      sendJsonObjectResponse: (
        _req: ExpressRequest,
        _res: ExpressResponse,
        body: JSONObject,
      ): void => {
        responses.push(body);
      },
    } as unknown as JSONObject,
  });
  standIn("Common/Server/Utils/Logger", {
    __esModule: true,
    default: {
      debug: doNothing,
      info: doNothing,
      warn: doNothing,
      error: doNothing,
    } as unknown as JSONObject,
  });
  // The real decorator needs a live tracer provider.
  standIn("Common/Server/Utils/Telemetry/CaptureSpan", {
    __esModule: true,
    default: ((): (() => void) => {
      return doNothing;
    }) as unknown as JSONObject,
  });

  /*
   * The store keeps each file and says how many symbols it has. Its model
   * is loaded now: in the window, loading it would be counted.
   */
  const dsymModel: typeof TelemetryDsym = (
    await import("Common/Models/DatabaseModels/TelemetryDsym")
  ).default;

  standIn("Common/Server/Services/TelemetryDsymService", {
    __esModule: true,
    default: {
      replaceSymbolFile: async (data: {
        file: { symbols: string | Array<unknown> };
      }): Promise<TelemetryDsym> => {
        const dsym: TelemetryDsym = new dsymModel();
        dsym._id = ObjectID.generate().toString();
        dsym.symbolCount =
          typeof data.file.symbols === "string"
            ? countStoredAppleSymbols(data.file.symbols)
            : data.file.symbols.length;
        return dsym;
      },
    } as unknown as JSONObject,
  });

  const DsymIngestService: typeof import("../../../FeatureSet/Telemetry/Services/DsymIngestService").default =
    (await import("../../../FeatureSet/Telemetry/Services/DsymIngestService"))
      .default;

  const zip: Buffer = largeUpload({
    appFunctions: Number(process.argv[2]),
    frameworkFunctions: Number(process.argv[3]),
  });
  const req: ExpressRequest = {
    projectId: ObjectID.generate(),
    body: { appName: "storefront-ios" },
    files: [
      // As multer leaves a part: its bytes in memory of their own.
      {
        fieldname: "dsym",
        originalname: "dSYMs.zip",
        buffer: Buffer.from(zip),
      },
    ],
    headers: {},
  } as unknown as ExpressRequest;
  let nextCalledWith: string | null = null;
  const next: NextFunction = (error?: unknown): void => {
    nextCalledWith = String(error);
  };

  const whileUploaded: number = await longestBusyStretchWhile(async () => {
    await DsymIngestService.uploadDsyms(req, {} as ExpressResponse, next);
  });

  // The same upload, read on this thread, as the route read it before.
  const whileReadHere: number = await longestBusyStretchWhile(() => {
    DsymIngestService.normalizeSymbolFiles(
      DsymIngestService.readSymbolFilesFromParts([
        { fieldname: "dsym", originalname: "dSYMs.zip", buffer: zip },
      ]),
    );
  });

  return {
    whileUploaded: whileUploaded,
    whileReadHere: whileReadHere,
    responses: responses.length,
    dsyms: ((responses[0]?.["dsyms"] as Array<JSONObject>) || []).map(
      (dsym: JSONObject): string => {
        return `${dsym["binaryName"]} ${dsym["symbolCount"]}`;
      },
    ),
    nextCalledWith: nextCalledWith,
  };
}

measure()
  .then((measurement: DsymUploadEventLoopMeasurement): void => {
    process.stdout.write(
      `${RESULTS_PREFIX}${JSON.stringify(measurement)}\n`,
      (): void => {
        process.exit(0);
      },
    );
  })
  .catch((error: unknown): void => {
    process.stderr.write(
      `${error instanceof Error ? error.stack : String(error)}\n`,
      (): void => {
        process.exit(1);
      },
    );
  });
