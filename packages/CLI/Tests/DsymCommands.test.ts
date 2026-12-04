import { Command } from "commander";
import API from "Common/Utils/API";
import HTTPErrorResponse from "Common/Types/API/HTTPErrorResponse";
import HTTPResponse from "Common/Types/API/HTTPResponse";
import { JSONObject } from "Common/Types/JSON";
import Sleep from "Common/Types/Sleep";
import {
  AppleSymbolFile,
  decodeAppleSymbols,
} from "Common/Utils/Telemetry/AppleSymbols";
import {
  APP_SYMBOLS,
  APP_TEXT_END_OFFSET,
  APP_UUID,
  CPU_SUBTYPE_ARM64_ALL,
  CPU_TYPE_ARM64,
  FRAMEWORK_UUID,
  buildAppMachO,
  buildMachO,
  buildZip,
  dsymBundleEntries,
} from "Common/Tests/Server/Utils/Telemetry/AppleDebugSymbols/MachOFixtures";
import {
  DSYM_UPLOAD_DEFAULT_RETRY_AFTER_SECONDS,
  DSYM_UPLOAD_MAX_ATTEMPTS,
  DSYM_UPLOAD_MAX_RETRY_AFTER_SECONDS,
  DSYM_UPLOAD_PATH,
  DsymUploadFile,
  DsymUploadRefusedError,
  buildDsymUploads,
  describeDsymUpload,
  describeDsymUploadRefusal,
  dsymUploadRetryWaitSeconds,
  readDsymFiles,
  sendDsyms,
} from "../Commands/DsymCommands";
import { buildProgram } from "../Program";
import * as fs from "fs";
import { createServer, IncomingMessage, Server, ServerResponse } from "http";
import { AddressInfo } from "net";
import * as os from "os";
import * as path from "path";

/*
 * oneuptime dsym upload (#9922) reads an iOS app's dSYMs on the machine
 * that built it - bundles, folders and zips of them, or DWARF files - and
 * sends only each binary's UUID, architecture and function symbols, with a
 * telemetry ingestion key, in requests that fit the upload's body cap.
 */

const CONFIG_FILE: string = path.join(
  os.homedir(),
  ".oneuptime",
  "config.json",
);
const URL_ENV: string = "ONEUPTIME_URL";
const KEY_ENV: string = "ONEUPTIME_TELEMETRY_INGESTION_KEY";

// A binary with a UUID and code, but no symbols: stripped before its dSYM.
function strippedMachO(uuid: string): Buffer {
  return buildMachO({
    cpuType: CPU_TYPE_ARM64,
    cpuSubtype: CPU_SUBTYPE_ARM64_ALL,
    uuid,
    segments: [
      {
        name: "__TEXT",
        address: 0x100000000,
        size: 0x2000,
        sections: [],
      },
    ],
    symbols: [],
  });
}

// A .dSYM bundle on disk, as Xcode writes one.
function writeBundle(
  directory: string,
  bundle: string,
  binary: string,
  dwarf: Buffer,
): string {
  const dwarfDirectory: string = path.join(
    directory,
    bundle,
    "Contents",
    "Resources",
    "DWARF",
  );

  fs.mkdirSync(dwarfDirectory, { recursive: true });
  fs.writeFileSync(path.join(dwarfDirectory, binary), dwarf);

  return path.join(directory, bundle);
}

function symbolFile(
  name: string,
  uuid: string,
  count: number,
): AppleSymbolFile {
  return {
    debugId: uuid,
    architecture: "arm64",
    binaryName: name,
    symbols: Array.from({ length: count }, (_: unknown, index: number) => {
      return { offset: 0x4000 + index * 16, name: `function_${index}` };
    }),
    textEndOffset: 0x4000 + count * 16,
  };
}

// OneUptime's refusal of an upload while it reads others (DsymUploadBusyError).
const BUSY_MESSAGE: string =
  "OneUptime is reading other dSYM uploads. Send this one again in 10 seconds.";

function busy(
  headers: Record<string, string>,
  statusCode: number = 429,
): HTTPErrorResponse {
  return new HTTPErrorResponse(statusCode, { message: BUSY_MESSAGE }, headers);
}

function storedAnswer(files: Array<DsymUploadFile>): HTTPResponse<JSONObject> {
  return new HTTPResponse<JSONObject>(
    200,
    {
      dsyms: files.map((file: DsymUploadFile) => {
        return {
          debugId: file.debugId,
          architecture: file.architecture,
          binaryName: file.binaryName,
        };
      }),
    },
    {},
  );
}

describe("what is read of the dSYMs", () => {
  let directory: string;

  beforeEach(() => {
    directory = fs.mkdtempSync(path.join(os.tmpdir(), "dsym-upload-"));
  });

  afterEach(() => {
    fs.rmSync(directory, { recursive: true, force: true });
  });

  test("a .dSYM bundle: its binary's UUID, architecture and functions", () => {
    const bundle: string = writeBundle(
      directory,
      "MyApp.app.dSYM",
      "MyApp",
      buildAppMachO({ uuid: APP_UUID }),
    );

    expect(readDsymFiles([bundle])).toEqual({
      files: [
        {
          debugId: APP_UUID,
          architecture: "arm64",
          binaryName: "MyApp",
          symbols: [...APP_SYMBOLS],
          textEndOffset: APP_TEXT_END_OFFSET,
        },
      ],
      withoutSymbols: [],
    });
  });

  test("an archive's dSYMs folder, and a zip of them, read every binary in them once", () => {
    writeBundle(
      directory,
      "MyApp.app.dSYM",
      "MyApp",
      buildAppMachO({ uuid: APP_UUID }),
    );
    writeBundle(
      directory,
      "CartKit.framework.dSYM",
      "CartKit",
      buildAppMachO({ uuid: FRAMEWORK_UUID }),
    );

    const archive: string = path.join(directory, "dSYMs.zip");
    fs.writeFileSync(
      archive,
      buildZip(
        dsymBundleEntries({
          bundle: "MyApp.app.dSYM",
          binary: "MyApp",
          dwarf: buildAppMachO({ uuid: APP_UUID }),
        }),
      ),
    );

    const read: Array<string> = readDsymFiles([directory, archive])
      .files.map((file: AppleSymbolFile) => {
        return `${file.binaryName} ${file.debugId}`;
      })
      .sort();

    expect(read).toEqual([`CartKit ${FRAMEWORK_UUID}`, `MyApp ${APP_UUID}`]);
  });

  test("a stripped binary is set aside to be warned of, and alone is nothing to upload", () => {
    const app: string = writeBundle(
      directory,
      "MyApp.app.dSYM",
      "MyApp",
      buildAppMachO({ uuid: APP_UUID }),
    );
    const stripped: string = writeBundle(
      directory,
      "CartKit.framework.dSYM",
      "CartKit",
      strippedMachO(FRAMEWORK_UUID),
    );

    const read: {
      files: Array<AppleSymbolFile>;
      withoutSymbols: Array<AppleSymbolFile>;
    } = readDsymFiles([app, stripped]);

    expect(
      read.files.map((file: AppleSymbolFile) => {
        return file.binaryName;
      }),
    ).toEqual(["MyApp"]);
    expect(
      read.withoutSymbols.map((file: AppleSymbolFile) => {
        return file.binaryName;
      }),
    ).toEqual(["CartKit"]);

    expect(() => {
      return readDsymFiles([stripped]);
    }).toThrow(
      `There are no function symbols in CartKit (arm64, ${FRAMEWORK_UUID}): a binary stripped before its dSYM is made leaves none.`,
    );
  });

  test("no path, a missing one, or one with no dSYM in it is an error", () => {
    expect(() => {
      return readDsymFiles([]);
    }).toThrow("Name the dSYMs to upload");

    const missing: string = path.join(directory, "Missing.dSYM");

    expect(() => {
      return readDsymFiles([missing]);
    }).toThrow(`${missing} does not exist.`);

    fs.mkdirSync(path.join(directory, "empty"));

    expect(() => {
      return readDsymFiles([path.join(directory, "empty")]);
    }).toThrow("There is no dSYM in");
  });
});

describe("the requests they are sent in", () => {
  test("each binary's symbols as OneUptime keeps them", () => {
    const uploads: Array<Array<DsymUploadFile>> = buildDsymUploads([
      symbolFile("MyApp", APP_UUID, 3),
    ]);

    expect(uploads).toHaveLength(1);
    expect(uploads[0]![0]).toMatchObject({
      debugId: APP_UUID,
      architecture: "arm64",
      binaryName: "MyApp",
    });
    expect(decodeAppleSymbols(uploads[0]![0]!.symbols)!.names).toEqual([
      "function_0",
      "function_1",
      "function_2",
    ]);
  });

  test("as many binaries a request as fit, and one larger than that alone", () => {
    const files: Array<AppleSymbolFile> = [
      symbolFile("A", APP_UUID, 10),
      symbolFile("B", FRAMEWORK_UUID, 10),
      symbolFile("C", "11111111-2222-3333-4444-555555555555", 400),
      symbolFile("D", "66666666-7777-8888-9999-AAAAAAAAAAAA", 10),
    ];

    const uploads: Array<Array<DsymUploadFile>> = buildDsymUploads(files, {
      maxBytes: 2000,
      maxFiles: 100,
    });

    expect(
      uploads.map((upload: Array<DsymUploadFile>) => {
        return upload.map((file: DsymUploadFile) => {
          return file.binaryName;
        });
      }),
    ).toEqual([["A", "B"], ["C"], ["D"]]);

    expect(
      buildDsymUploads(files, { maxBytes: 10_000_000, maxFiles: 3 }).map(
        (upload: Array<DsymUploadFile>) => {
          return upload.length;
        },
      ),
    ).toEqual([3, 1]);
  });

  test("what OneUptime stored, in one line", () => {
    expect(
      describeDsymUpload([
        { binaryName: "MyApp", architecture: "arm64", debugId: APP_UUID },
        {
          binaryName: "CartKit",
          architecture: "arm64",
          debugId: FRAMEWORK_UUID,
        },
      ]),
    ).toBe(
      `Uploaded 2 dSYMs: MyApp (arm64, ${APP_UUID}), CartKit (arm64, ${FRAMEWORK_UUID}).`,
    );
    expect(
      describeDsymUpload([
        { binaryName: "MyApp", architecture: "arm64", debugId: APP_UUID },
      ]),
    ).toBe(`Uploaded 1 dSYM: MyApp (arm64, ${APP_UUID}).`);
    expect(describeDsymUpload([])).toBe("Uploaded no dSYM.");
  });
});

describe("oneuptime dsym upload", () => {
  let directory: string;
  let post: jest.SpyInstance;
  let logSpy: jest.SpyInstance;
  let errorSpy: jest.SpyInstance;
  let exitSpy: jest.SpyInstance;

  beforeEach(() => {
    if (fs.existsSync(CONFIG_FILE)) {
      fs.unlinkSync(CONFIG_FILE);
    }

    delete process.env[URL_ENV];
    delete process.env[KEY_ENV];
    process.env["NO_COLOR"] = "1";
    directory = fs.mkdtempSync(path.join(os.tmpdir(), "dsym-upload-"));
    post = jest.spyOn(API, "post").mockImplementation((async (request: {
      data: JSONObject;
    }) => {
      const files: Array<JSONObject> = request.data[
        "symbolFiles"
      ] as Array<JSONObject>;

      return new HTTPResponse<JSONObject>(
        200,
        {
          dsyms: files.map((file: JSONObject) => {
            return {
              debugId: file["debugId"],
              architecture: file["architecture"],
              binaryName: file["binaryName"],
            };
          }),
        },
        {},
      );
    }) as never);
    logSpy = jest.spyOn(console, "log").mockImplementation(() => {});
    errorSpy = jest.spyOn(console, "error").mockImplementation(() => {});
    exitSpy = jest
      .spyOn(process, "exit")
      .mockImplementation((() => {}) as never);
  });

  afterEach(() => {
    jest.restoreAllMocks();
    fs.rmSync(directory, { recursive: true, force: true });
    delete process.env[URL_ENV];
    delete process.env[KEY_ENV];
    delete process.env["NO_COLOR"];
  });

  async function upload(args: Array<string>): Promise<void> {
    const program: Command = buildProgram();
    program.exitOverride();
    await program.parseAsync(["node", "oneuptime", "dsym", "upload", ...args]);
  }

  test("sends each binary's symbols with the ingestion key, and says what was stored", async () => {
    const bundle: string = writeBundle(
      directory,
      "MyApp.app.dSYM",
      "MyApp",
      buildAppMachO({ uuid: APP_UUID }),
    );

    await upload([
      bundle,
      "--app",
      "storefront-ios",
      "--url",
      "https://oneuptime.example.com",
      "--ingestion-key",
      "key-1",
    ]);

    const request: JSONObject = post.mock.calls[0][0] as JSONObject;

    expect(String(request["url"])).toBe(
      `https://oneuptime.example.com${DSYM_UPLOAD_PATH}`,
    );
    expect((request["headers"] as JSONObject)["x-oneuptime-token"]).toBe(
      "key-1",
    );
    expect(request["options"]).toEqual({ sameServerRedirectsOnly: true });
    expect((request["data"] as JSONObject)["appName"]).toBe("storefront-ios");
    expect(
      ((request["data"] as JSONObject)["symbolFiles"] as Array<JSONObject>)[0],
    ).toMatchObject({ debugId: APP_UUID, binaryName: "MyApp" });
    expect(logSpy).toHaveBeenCalledWith(
      `Uploaded 1 dSYM: MyApp (arm64, ${APP_UUID}).`,
    );
    expect(exitSpy).not.toHaveBeenCalled();
  });

  test("warns of a stripped binary it leaves out, on standard error", async () => {
    const app: string = writeBundle(
      directory,
      "MyApp.app.dSYM",
      "MyApp",
      buildAppMachO({ uuid: APP_UUID }),
    );
    const stripped: string = writeBundle(
      directory,
      "CartKit.framework.dSYM",
      "CartKit",
      strippedMachO(FRAMEWORK_UUID),
    );

    await upload([
      app,
      stripped,
      "--url",
      "https://oneuptime.example.com",
      "--ingestion-key",
      "key-1",
    ]);

    expect(errorSpy.mock.calls.flat().join(" ")).toContain(
      `Left out CartKit (arm64, ${FRAMEWORK_UUID}), with no function symbols`,
    );
    expect(logSpy).toHaveBeenCalledWith(
      `Uploaded 1 dSYM: MyApp (arm64, ${APP_UUID}).`,
    );
  });

  test("with no ingestion key, says where to make one and sends nothing", async () => {
    const bundle: string = writeBundle(
      directory,
      "MyApp.app.dSYM",
      "MyApp",
      buildAppMachO({ uuid: APP_UUID }),
    );

    await upload([bundle, "--url", "https://oneuptime.example.com"]);

    expect(post).not.toHaveBeenCalled();
    expect(errorSpy.mock.calls.flat().join(" ")).toContain(
      "No telemetry ingestion key found.",
    );
    expect(exitSpy).toHaveBeenCalled();
  });

  /*
   * #12674: OneUptime reads one upload at a time and holds eight more
   * (#12289); the next is refused with a 429 that says to come back in ten
   * seconds. The step used to fail on it.
   */
  test("REGRESSION: a 429 no longer fails the build: it waits as long as asked, sends the upload again, and says what was stored", async () => {
    const sleep: jest.SpyInstance = jest
      .spyOn(Sleep, "sleep")
      .mockResolvedValue(undefined);
    const bundle: string = writeBundle(
      directory,
      "MyApp.app.dSYM",
      "MyApp",
      buildAppMachO({ uuid: APP_UUID }),
    );

    post.mockImplementationOnce(async () => {
      return busy({ "retry-after": "10" });
    });

    await upload([
      bundle,
      "--url",
      "https://oneuptime.example.com",
      "--ingestion-key",
      "key-1",
    ]);

    expect(post).toHaveBeenCalledTimes(2);
    expect(post.mock.calls[1][0]).toEqual(post.mock.calls[0][0]);
    expect(sleep.mock.calls).toEqual([[10000]]);
    expect(errorSpy.mock.calls.flat()).toEqual([
      `OneUptime is busy (429): sending the upload again in 10 seconds, attempt 2 of ${DSYM_UPLOAD_MAX_ATTEMPTS}.`,
    ]);
    expect(logSpy).toHaveBeenCalledWith(
      `Uploaded 1 dSYM: MyApp (arm64, ${APP_UUID}).`,
    );
    expect(exitSpy).not.toHaveBeenCalled();
  });

  test("refused at every attempt, it fails with OneUptime's message, as before, and says how often and what to do", async () => {
    const sleep: jest.SpyInstance = jest
      .spyOn(Sleep, "sleep")
      .mockResolvedValue(undefined);
    const bundle: string = writeBundle(
      directory,
      "MyApp.app.dSYM",
      "MyApp",
      buildAppMachO({ uuid: APP_UUID }),
    );

    post.mockImplementation(async () => {
      return busy({ "retry-after": "10" });
    });

    await upload([
      bundle,
      "--url",
      "https://oneuptime.example.com",
      "--ingestion-key",
      "key-1",
    ]);

    const waits: number = DSYM_UPLOAD_MAX_ATTEMPTS - 1;

    expect(post).toHaveBeenCalledTimes(DSYM_UPLOAD_MAX_ATTEMPTS);
    expect(sleep).toHaveBeenCalledTimes(waits);
    expect(errorSpy.mock.calls.flat().slice(waits)).toEqual([
      `API error (429): ${BUSY_MESSAGE}`,
      `OneUptime refused it ${DSYM_UPLOAD_MAX_ATTEMPTS} times, over ${waits * 10} seconds. Run the upload again in a few minutes.`,
    ]);
    expect(logSpy).not.toHaveBeenCalled();
    expect(exitSpy).toHaveBeenCalledWith(1);
  });

  test("asked for JSON, the refusal is one JSON object, what to do in its hint", async () => {
    jest.spyOn(Sleep, "sleep").mockResolvedValue(undefined);
    const bundle: string = writeBundle(
      directory,
      "MyApp.app.dSYM",
      "MyApp",
      buildAppMachO({ uuid: APP_UUID }),
    );

    post.mockImplementation(async () => {
      return busy({ "retry-after": "10" });
    });

    const args: Array<string> = [
      bundle,
      "--url",
      "https://oneuptime.example.com",
      "--ingestion-key",
      "key-1",
      "--json",
    ];
    const originalArgv: Array<string> = [...process.argv];

    // An error is printed as JSON when the command line asks for it.
    process.argv = ["node", "oneuptime", "dsym", "upload", ...args];

    try {
      await upload(args);
    } finally {
      process.argv = originalArgv;
    }

    const printed: Array<string> = errorSpy.mock.calls.flat() as Array<string>;

    expect(JSON.parse(printed[printed.length - 1]!)).toEqual({
      error: {
        message: `API error (429): ${BUSY_MESSAGE}`,
        status: 429,
        exitCode: 1,
        hint: `OneUptime refused it ${DSYM_UPLOAD_MAX_ATTEMPTS} times, over ${(DSYM_UPLOAD_MAX_ATTEMPTS - 1) * 10} seconds. Run the upload again in a few minutes.`,
      },
    });
    expect(logSpy).not.toHaveBeenCalled();
  });

  test("a refusal that is not for now fails at once, as before: one request, no wait, no hint", async () => {
    const sleep: jest.SpyInstance = jest
      .spyOn(Sleep, "sleep")
      .mockResolvedValue(undefined);
    const bundle: string = writeBundle(
      directory,
      "MyApp.app.dSYM",
      "MyApp",
      buildAppMachO({ uuid: APP_UUID }),
    );

    post.mockImplementation(async () => {
      return new HTTPErrorResponse(
        400,
        { message: "Too many symbol files in one upload." },
        {},
      );
    });

    await upload([
      bundle,
      "--url",
      "https://oneuptime.example.com",
      "--ingestion-key",
      "key-1",
    ]);

    expect(post).toHaveBeenCalledTimes(1);
    expect(sleep).not.toHaveBeenCalled();
    expect(errorSpy.mock.calls.flat()).toEqual([
      "API error (400): Too many symbol files in one upload.",
    ]);
    expect(exitSpy).toHaveBeenCalledWith(1);
  });
});

describe("how long a refused request waits before it is sent again", () => {
  const now: number = Date.parse("2026-12-04T12:00:00.000Z");

  function waitFor(
    headers: unknown,
    statusCode: number = 429,
    attempt: number = 1,
  ): number | undefined {
    return dsymUploadRetryWaitSeconds({
      statusCode,
      headers,
      attempt,
      nowMs: now,
    });
  }

  test("as long as its Retry-After says: seconds, or a date", () => {
    expect(waitFor({ "retry-after": "10" })).toBe(10);
    expect(waitFor({ "retry-after": "7" }, 503)).toBe(7);
    expect(waitFor({ "retry-after": "Fri, 04 Dec 2026 12:00:20 GMT" })).toBe(
      20,
    );
    // The header's name in any case, as a proxy may write it.
    expect(waitFor({ "Retry-After": "12" })).toBe(12);
  });

  test("at least a second, at most a minute, and ten seconds when it says none or none that can be read", () => {
    expect(waitFor({ "retry-after": "0" })).toBe(1);
    expect(waitFor({ "retry-after": "Fri, 04 Dec 2026 11:00:00 GMT" })).toBe(1);
    expect(waitFor({ "retry-after": "3600" })).toBe(
      DSYM_UPLOAD_MAX_RETRY_AFTER_SECONDS,
    );
    expect(waitFor({ "retry-after": "99999999999999999999999" })).toBe(
      DSYM_UPLOAD_MAX_RETRY_AFTER_SECONDS,
    );
    expect(DSYM_UPLOAD_MAX_RETRY_AFTER_SECONDS).toBe(60);

    for (const headers of [
      {},
      undefined,
      { "retry-after": "" },
      { "retry-after": "soon" },
      { "retry-after": "-5" },
      { "retry-after": "1.5" },
      { "retry-after": "5 seconds" },
    ]) {
      expect({ headers, wait: waitFor(headers) }).toEqual({
        headers,
        wait: DSYM_UPLOAD_DEFAULT_RETRY_AFTER_SECONDS,
      });
    }

    expect(DSYM_UPLOAD_DEFAULT_RETRY_AFTER_SECONDS).toBe(10);
  });

  test("only a 429 or a 503 is sent again", () => {
    for (const statusCode of [400, 401, 403, 404, 413, 422, 500, 502, 504]) {
      expect({
        statusCode,
        wait: waitFor({ "retry-after": "10" }, statusCode),
      }).toEqual({ statusCode, wait: undefined });
    }
  });

  test("and not after the last attempt: five in all", () => {
    expect(DSYM_UPLOAD_MAX_ATTEMPTS).toBe(5);

    for (
      let attempt: number = 1;
      attempt < DSYM_UPLOAD_MAX_ATTEMPTS;
      attempt++
    ) {
      expect(waitFor({ "retry-after": "10" }, 429, attempt)).toBe(10);
    }

    expect(
      waitFor({ "retry-after": "10" }, 429, DSYM_UPLOAD_MAX_ATTEMPTS),
    ).toBeUndefined();
  });
});

describe("sendDsyms, refused for now", () => {
  const symbolFiles: Array<DsymUploadFile> = buildDsymUploads([
    symbolFile("MyApp", APP_UUID, 3),
  ])[0]!;
  let post: jest.SpyInstance;
  let sleep: jest.SpyInstance;
  let errorSpy: jest.SpyInstance;

  beforeEach(() => {
    process.env["NO_COLOR"] = "1";
    // Every answer is the test's own: nothing goes over the network.
    post = jest
      .spyOn(API, "post")
      .mockRejectedValue(new Error("A request the test did not answer."));
    sleep = jest.spyOn(Sleep, "sleep").mockResolvedValue(undefined);
    errorSpy = jest.spyOn(console, "error").mockImplementation(() => {});
  });

  afterEach(() => {
    jest.restoreAllMocks();
    delete process.env["NO_COLOR"];
  });

  function send(): Promise<Array<JSONObject>> {
    return sendDsyms({
      instanceUrl: "https://oneuptime.example.com",
      ingestionKey: "key-1",
      appName: "storefront-ios",
      symbolFiles,
    });
  }

  test("sends the same request again after each wait, and resolves to what OneUptime stored once it is taken", async () => {
    post
      .mockResolvedValueOnce(busy({ "retry-after": "10" }))
      .mockResolvedValueOnce(busy({ "retry-after": "3" }, 503))
      .mockResolvedValueOnce(storedAnswer(symbolFiles));

    await expect(send()).resolves.toEqual([
      { debugId: APP_UUID, architecture: "arm64", binaryName: "MyApp" },
    ]);

    expect(post).toHaveBeenCalledTimes(3);
    expect(post.mock.calls[1][0]).toEqual(post.mock.calls[0][0]);
    expect(post.mock.calls[2][0]).toEqual(post.mock.calls[0][0]);
    expect(sleep.mock.calls).toEqual([[10000], [3000]]);
    expect(errorSpy.mock.calls.flat()).toEqual([
      "OneUptime is busy (429): sending the upload again in 10 seconds, attempt 2 of 5.",
      "OneUptime is busy (503): sending the upload again in 3 seconds, attempt 3 of 5.",
    ]);
  });

  test("each wait comes before the request it is for", async () => {
    const events: Array<string> = [];

    post.mockImplementation(async () => {
      events.push("post");

      return events.length === 1
        ? busy({ "retry-after": "10" })
        : storedAnswer(symbolFiles);
    });
    sleep.mockImplementation(async (ms: number) => {
      events.push(`sleep ${ms}`);
    });

    await send();

    expect(events).toEqual(["post", "sleep 10000", "post"]);
  });

  test("gives up after the last attempt with OneUptime's message, having waited four minutes at the very most", async () => {
    post.mockResolvedValue(busy({ "retry-after": "86400" }));

    const refusal: unknown = await send().catch((error: unknown) => {
      return error;
    });

    expect(refusal).toBeInstanceOf(DsymUploadRefusedError);
    expect((refusal as DsymUploadRefusedError).message).toBe(
      `API error (429): ${BUSY_MESSAGE}`,
    );
    expect((refusal as DsymUploadRefusedError).attempts).toBe(5);
    expect((refusal as DsymUploadRefusedError).waitedSeconds).toBe(240);
    expect(post).toHaveBeenCalledTimes(5);
    expect(sleep.mock.calls).toEqual([[60000], [60000], [60000], [60000]]);
  });

  test("a refusal that is not for now is not sent again: one request, OneUptime's message, as before", async () => {
    for (const statusCode of [400, 401, 413, 500, 502]) {
      post.mockClear();
      post.mockResolvedValue(
        new HTTPErrorResponse(statusCode, { message: "No." }, {}),
      );

      const error: unknown = await send().catch((thrown: unknown) => {
        return thrown;
      });

      expect({
        statusCode,
        message: (error as Error).message,
        isRefusalForNow: error instanceof DsymUploadRefusedError,
        requests: post.mock.calls.length,
      }).toEqual({
        statusCode,
        message: `API error (${statusCode}): No.`,
        isRefusalForNow: false,
        requests: 1,
      });
    }

    expect(sleep).not.toHaveBeenCalled();
    expect(errorSpy).not.toHaveBeenCalled();
  });

  test("a refusal for now, then one that is not, fails with the second's message", async () => {
    post
      .mockResolvedValueOnce(busy({ "retry-after": "10" }))
      .mockResolvedValueOnce(
        new HTTPErrorResponse(401, { message: "Invalid ingestion key." }, {}),
      );

    const error: unknown = await send().catch((thrown: unknown) => {
      return thrown;
    });

    expect((error as Error).message).toBe(
      "API error (401): Invalid ingestion key.",
    );
    expect(post).toHaveBeenCalledTimes(2);
    expect(sleep.mock.calls).toEqual([[10000]]);
  });
});

describe("what a refusal at every attempt says to do", () => {
  test("when nothing was taken: how often it was refused, and to run it again", () => {
    expect(
      describeDsymUploadRefusal({
        refusal: new DsymUploadRefusedError({
          message: `API error (429): ${BUSY_MESSAGE}`,
          attempts: 5,
          waitedSeconds: 40,
        }),
        stored: [],
      }),
    ).toBe(
      "OneUptime refused it 5 times, over 40 seconds. Run the upload again in a few minutes.",
    );
  });

  test("when a request before it was taken: what was uploaded, and that the rest was refused", () => {
    expect(
      describeDsymUploadRefusal({
        refusal: new DsymUploadRefusedError({
          message: `API error (503): ${BUSY_MESSAGE}`,
          attempts: 5,
          waitedSeconds: 40,
        }),
        stored: [
          { debugId: APP_UUID, architecture: "arm64", binaryName: "MyApp" },
        ],
      }),
    ).toBe(
      `Uploaded 1 dSYM: MyApp (arm64, ${APP_UUID}). OneUptime refused the rest 5 times, over 40 seconds. Run the upload again in a few minutes.`,
    );
  });
});

/*
 * Over real HTTP: a server on this machine that refuses the upload with a
 * 429 and a Retry-After, as OneUptime does while it reads other uploads,
 * then takes it. The wait is a real one.
 */
describe("sendDsyms over HTTP, refused for now", () => {
  interface Received {
    at: number;
    headers: IncomingMessage["headers"];
    body: string;
  }

  let http: Server;
  let origin: string;
  let received: Array<Received>;
  let refusals: number;

  beforeAll(async () => {
    http = createServer((req: IncomingMessage, res: ServerResponse) => {
      let body: string = "";

      req.on("data", (chunk: Buffer) => {
        body += chunk.toString("utf8");
      });

      req.on("end", () => {
        received.push({ at: Date.now(), headers: req.headers, body });

        if (received.length <= refusals) {
          res.writeHead(429, {
            "content-type": "application/json",
            "Retry-After": "1",
          });
          res.end(JSON.stringify({ message: BUSY_MESSAGE }));
          return;
        }

        const files: Array<JSONObject> = JSON.parse(body)[
          "symbolFiles"
        ] as Array<JSONObject>;

        res.writeHead(200, { "content-type": "application/json" });
        res.end(
          JSON.stringify({
            dsyms: files.map((file: JSONObject) => {
              return {
                debugId: file["debugId"],
                architecture: file["architecture"],
                binaryName: file["binaryName"],
              };
            }),
          }),
        );
      });
    });

    await new Promise<void>((resolve: () => void) => {
      http.listen(0, "127.0.0.1", resolve);
    });

    origin = `http://127.0.0.1:${(http.address() as AddressInfo).port}`;
  });

  afterAll(async () => {
    await new Promise<void>((resolve: () => void) => {
      http.close(() => {
        resolve();
      });
    });
  });

  beforeEach(() => {
    received = [];
    process.env["NO_COLOR"] = "1";
    jest.spyOn(console, "error").mockImplementation(() => {});
  });

  afterEach(() => {
    jest.restoreAllMocks();
    delete process.env["NO_COLOR"];
  });

  test("waits the second its Retry-After asks, then sends the same body with the same key, and is taken", async () => {
    refusals = 1;
    const symbolFiles: Array<DsymUploadFile> = buildDsymUploads([
      symbolFile("MyApp", APP_UUID, 3),
    ])[0]!;

    await expect(
      sendDsyms({
        instanceUrl: origin,
        ingestionKey: "key-1",
        symbolFiles,
      }),
    ).resolves.toEqual([
      { debugId: APP_UUID, architecture: "arm64", binaryName: "MyApp" },
    ]);

    expect(received).toHaveLength(2);
    expect(received[1]!.at - received[0]!.at).toBeGreaterThanOrEqual(950);
    expect(received[1]!.body).toBe(received[0]!.body);
    expect(received[1]!.headers["x-oneuptime-token"]).toBe("key-1");
    expect(JSON.parse(received[1]!.body)["symbolFiles"]).toEqual(symbolFiles);
  });

  test("refused at every attempt, it fails with the server's message after the last", async () => {
    refusals = DSYM_UPLOAD_MAX_ATTEMPTS;
    jest.spyOn(Sleep, "sleep").mockResolvedValue(undefined);

    await expect(
      sendDsyms({
        instanceUrl: origin,
        ingestionKey: "key-1",
        symbolFiles: buildDsymUploads([symbolFile("MyApp", APP_UUID, 3)])[0]!,
      }),
    ).rejects.toThrow(`API error (429): ${BUSY_MESSAGE}`);

    expect(received).toHaveLength(DSYM_UPLOAD_MAX_ATTEMPTS);
  });
});
