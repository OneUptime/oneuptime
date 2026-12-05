import { describe, expect, test } from "@jest/globals";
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

/*
 * THE POD'S OTHER REQUESTS, WHILE A dSYM UPLOAD IS READ (#12289).
 *
 * Reading an upload - its zip inflated and checked, each DWARF file's
 * symbol table read and sorted, every table written as OneUptime stores it
 * - is CPU and nothing else, and it ran on the thread that serves every
 * request the pod takes: the dashboard's API, OTLP ingest, health checks
 * all waited until it was done. Here an upload of the size an app and one
 * of its frameworks send, read by the route's handler, while a timer ticks
 * every 2 ms on this thread: the reading is done in the upload's thread,
 * and this thread is never busy for long between two of the timer's turns.
 * Read here instead, the same upload keeps it busy for all of the reading.
 *
 * Busy is counted in this thread's own CPU time (process.threadCpuUsage),
 * not by the clock. On a loaded machine, a thread can wait a long time for
 * a core without running anything, and the clock counts that wait as a
 * pause. Beside a parallel test shard this suite once saw 243 ms of such
 * waiting against its limit of 100. A thread that waits uses no CPU, so
 * load cannot make a stretch of its own work look longer. A long
 * synchronous step is CPU this thread spends without the timer getting a
 * turn, however the machine is loaded.
 */

jest.mock("Common/Server/Utils/Response", () => {
  return {
    __esModule: true,
    default: { sendJsonObjectResponse: jest.fn() },
  };
});

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
  };
});

jest.mock("Common/Server/Utils/Telemetry/CaptureSpan", () => {
  return {
    __esModule: true,
    default: () => {
      return (): void => {
        // No-op decorator: the real one needs a live tracer provider.
      };
    },
  };
});

jest.mock("Common/Server/Services/TelemetryDsymService", () => {
  return {
    __esModule: true,
    default: { replaceSymbolFile: jest.fn() },
  };
});

import Response from "Common/Server/Utils/Response";
import TelemetryDsymService from "Common/Server/Services/TelemetryDsymService";
import TelemetryDsym from "Common/Models/DatabaseModels/TelemetryDsym";
import DsymIngestService from "../../../FeatureSet/Telemetry/Services/DsymIngestService";

type MockedFn = ReturnType<typeof jest.fn>;

const MIB: number = 1024 * 1024;

// An app of 150,000 functions and a framework of 50,000, with 48 MiB of DWARF.
const APP_FUNCTIONS: number = 150_000;
const FRAMEWORK_FUNCTIONS: number = 50_000;

/*
 * Debug information as a DWARF file holds it: its tags and attributes'
 * names, over and over, among addresses and offsets. It deflates about as
 * a dSYM's does, to a fifth.
 */
const DEBUG_INFO: string =
  "DW_TAG_subprogram\0DW_AT_name\0DW_AT_low_pc\0DW_AT_high_pc\0DW_AT_decl_file\0";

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

// The two dSYMs, zipped as App Store Connect gives them.
function largeUpload(): Buffer {
  const random: SeededRandom = seededRandom(12289);

  return buildZip([
    ...dsymBundleEntries({
      bundle: "MyApp.app.dSYM",
      binary: "MyApp",
      dwarf: largeDwarf({
        uuid: APP_UUID,
        functions: APP_FUNCTIONS,
        bytes: 32 * MIB,
        random: random,
      }),
    }),
    ...dsymBundleEntries({
      bundle: "CartKit.framework.dSYM",
      binary: "CartKit",
      dwarf: largeDwarf({
        uuid: FRAMEWORK_UUID,
        functions: FRAMEWORK_FUNCTIONS,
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

describe("a large dSYM upload, read while the pod serves other requests", () => {
  test("is read in its own thread: the request thread is never held up long, as it was for all of the reading", async () => {
    const sendJsonMock: MockedFn =
      Response.sendJsonObjectResponse as unknown as MockedFn;

    (
      TelemetryDsymService.replaceSymbolFile as unknown as MockedFn
    ).mockImplementation(
      async (data: { file: { symbols: string | Array<unknown> } }) => {
        const dsym: TelemetryDsym = new TelemetryDsym();
        dsym._id = ObjectID.generate().toString();
        dsym.symbolCount =
          typeof data.file.symbols === "string"
            ? countStoredAppleSymbols(data.file.symbols)
            : data.file.symbols.length;
        return dsym;
      },
    );

    const zip: Buffer = largeUpload();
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
    const next: jest.Mock = jest.fn();

    const whileUploaded: number = await longestBusyStretchWhile(async () => {
      await DsymIngestService.uploadDsyms(
        req,
        {} as ExpressResponse,
        next as NextFunction,
      );
    });

    expect(next).not.toHaveBeenCalled();
    expect(sendJsonMock).toHaveBeenCalledTimes(1);
    expect(
      (
        (sendJsonMock.mock.calls[0]![2] as JSONObject)[
          "dsyms"
        ] as Array<JSONObject>
      )
        .map((dsym: JSONObject) => {
          return `${dsym["binaryName"]} ${dsym["symbolCount"]}`;
        })
        .sort(),
    ).toEqual([`CartKit ${FRAMEWORK_FUNCTIONS}`, `MyApp ${APP_FUNCTIONS}`]);

    // The same upload, read on this thread, as the route read it before.
    const whileReadHere: number = await longestBusyStretchWhile(() => {
      DsymIngestService.normalizeSymbolFiles(
        DsymIngestService.readSymbolFilesFromParts([
          { fieldname: "dsym", originalname: "dSYMs.zip", buffer: zip },
        ]),
      );
    });

    // Milliseconds of this thread's CPU at a stretch: the reading, all at once.
    expect(whileReadHere).toBeGreaterThan(150);
    // Handing the upload over and storing what comes back, a little at a time.
    expect(whileUploaded).toBeLessThan(100);
  });
});
