import { describe, expect, test } from "@jest/globals";
import v8 from "v8";
import {
  APP_SYMBOLS,
  APP_TEXT_END_OFFSET,
  APP_UUID,
  CPU_SUBTYPE_ARM64_ALL,
  CPU_TYPE_ARM64,
  FRAMEWORK_UUID,
  buildAppMachO,
  buildTinyMachO,
  buildZip,
  dsymBundleEntries,
} from "Common/Tests/Server/Utils/Telemetry/AppleDebugSymbols/MachOFixtures";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject } from "Common/Types/JSON";
import {
  AppleSymbol,
  AppleSymbolFile,
  AppleSymbolTable,
  StoredAppleSymbolFile,
  countStoredAppleSymbols,
  decodeAppleSymbols,
  encodeAppleSymbols,
} from "Common/Utils/Telemetry/AppleSymbols";
import DsymUploadReader, {
  DsymJsonUpload,
  DsymReadFailure,
  DsymUpload,
  MAX_DSYM_FILES_PER_REQUEST,
  UploadedFilePart,
} from "../../../FeatureSet/Telemetry/Utils/Dsym/DsymUploadReader";

/*
 * What a dSYM upload holds, read where it costs no request (#12289): the
 * reader an upload's thread runs. It answers what the request thread made
 * of an upload before - each binary normalizeSymbolFiles keeps, its symbols
 * written as encodeAppleSymbols writes them, counted as the stored row
 * counts them - and refuses what was refused, in the same words. Of the
 * CLI's JSON, only each binary's text fields go to the thread, and the
 * thread reads them as it read the body.
 */

// As postMessage copies a value from one thread to another.
function copiedAcrossThreads<T>(value: T): T {
  return v8.deserialize(v8.serialize(value)) as T;
}

// The CLI's table of the app's symbols, as it sends it.
const CLI_TABLE: string = encodeAppleSymbols({
  symbols: [...APP_SYMBOLS],
  textEndOffset: APP_TEXT_END_OFFSET,
});

// One binary as the CLI sends it.
function cliFile(overrides: JSONObject = {}): JSONObject {
  return {
    debugId: APP_UUID.replace(/-/g, "").toLowerCase(),
    architecture: "arm64",
    binaryName: "MyApp",
    symbols: CLI_TABLE,
    ...overrides,
  };
}

function part(originalname: string, buffer: Buffer): UploadedFilePart {
  return { fieldname: "dsym", originalname: originalname, buffer: buffer };
}

// A zip of two .dSYM bundles, as App Store Connect gives them.
function zipOfTwo(): Buffer {
  return buildZip([
    ...dsymBundleEntries({
      bundle: "MyApp.app.dSYM",
      binary: "MyApp",
      dwarf: buildAppMachO({ uuid: APP_UUID }),
    }),
    ...dsymBundleEntries({
      bundle: "CartKit.framework.dSYM",
      binary: "CartKit",
      dwarf: buildAppMachO({ uuid: FRAMEWORK_UUID }),
    }),
  ]);
}

/*
 * What the request thread stored for binaries it read, before #12289: each
 * kept by normalizeSymbolFiles, its table written by replaceSymbolFile and
 * counted by the row's onBeforeCreate.
 */
function storedBefore(
  files: Array<AppleSymbolFile>,
): Array<StoredAppleSymbolFile> {
  return DsymUploadReader.normalizeSymbolFiles(files).map(
    (file: AppleSymbolFile): StoredAppleSymbolFile => {
      const symbols: string = encodeAppleSymbols({
        symbols: file.symbols,
        textEndOffset: file.textEndOffset,
      });

      return {
        debugId: file.debugId,
        architecture: file.architecture,
        binaryName: file.binaryName,
        symbols: symbols,
        symbolCount: countStoredAppleSymbols(symbols),
      };
    },
  );
}

// A stored table's symbols, read back.
function symbolsOf(table: string): Array<AppleSymbol> {
  const decoded: AppleSymbolTable | null = decodeAppleSymbols(table);

  expect(decoded).not.toBeNull();

  return decoded!.offsets.map((offset: number, index: number): AppleSymbol => {
    return { offset: offset, name: decoded!.names[index]! };
  });
}

// What a read came to: its answer, or the error it was refused with.
function outcomeOf(read: () => unknown): JSONObject {
  try {
    return { answer: read() as JSONObject };
  } catch (error) {
    return {
      refused: (error as Error).message,
      badData: error instanceof BadDataException,
    };
  }
}

describe("an upload, read as the request thread read it", () => {
  test("a dSYM's DWARF file: its binary, its symbols as encodeAppleSymbols writes them", () => {
    expect(
      DsymUploadReader.read({
        parts: [part("MyApp", buildAppMachO({ uuid: APP_UUID }))],
      }),
    ).toEqual([
      {
        debugId: APP_UUID,
        architecture: "arm64",
        binaryName: "MyApp",
        symbols: CLI_TABLE,
        symbolCount: APP_SYMBOLS.length,
      },
    ]);
  });

  test("a zip of .dSYM bundles: every binary in it, stored as before, byte for byte", () => {
    const parts: Array<UploadedFilePart> = [part("dSYMs.zip", zipOfTwo())];
    const stored: Array<StoredAppleSymbolFile> = DsymUploadReader.read({
      parts: parts,
    });

    expect(stored).toEqual(
      storedBefore(DsymUploadReader.readSymbolFilesFromParts(parts)),
    );
    expect(
      stored
        .map((file: StoredAppleSymbolFile) => {
          return `${file.binaryName} ${file.debugId} ${file.symbolCount}`;
        })
        .sort(),
    ).toEqual([
      `CartKit ${FRAMEWORK_UUID} ${APP_SYMBOLS.length}`,
      `MyApp ${APP_UUID} ${APP_SYMBOLS.length}`,
    ]);

    for (const file of stored) {
      expect(symbolsOf(file.symbols)).toEqual([...APP_SYMBOLS]);
    }
  });

  test("the CLI's tables: each stored as the CLI wrote it", () => {
    const body: JSONObject = {
      appName: "storefront-ios",
      symbolFiles: [
        cliFile({ binaryName: "Old" }),
        cliFile(),
        cliFile({ debugId: FRAMEWORK_UUID, binaryName: "CartKit" }),
      ],
    };
    const stored: Array<StoredAppleSymbolFile> = DsymUploadReader.read({
      json: DsymUploadReader.jsonUploadOf(body),
    });

    expect(stored).toEqual(
      storedBefore(DsymUploadReader.readSymbolFilesFromJson(body)),
    );
    // A UUID given twice is stored once, as it was given last.
    expect(stored).toEqual([
      {
        debugId: APP_UUID,
        architecture: "arm64",
        binaryName: "MyApp",
        symbols: CLI_TABLE,
        symbolCount: APP_SYMBOLS.length,
      },
      {
        debugId: FRAMEWORK_UUID,
        architecture: "arm64",
        binaryName: "CartKit",
        symbols: CLI_TABLE,
        symbolCount: APP_SYMBOLS.length,
      },
    ]);
  });

  test("what was refused is refused in the same words, as an upload that is wrong (400)", () => {
    const stripped: Buffer = buildTinyMachO({
      cpuType: CPU_TYPE_ARM64,
      cpuSubtype: CPU_SUBTYPE_ARM64_ALL,
      uuid: FRAMEWORK_UUID,
    });
    const refusals: Array<[DsymUpload, string]> = [
      [
        { parts: [] },
        "No dSYM was uploaded. Attach each dSYM's DWARF file, or a zip of .dSYM bundles, as a multipart file part.",
      ],
      [{ parts: [part("MyApp", Buffer.alloc(0))] }, "MyApp is empty."],
      [
        {
          parts: [
            part("MyApp", buildAppMachO({ uuid: APP_UUID })),
            part("notes.txt", Buffer.from("not a dSYM")),
          ],
        },
        "notes.txt is neither a dSYM's DWARF file nor a zip of dSYMs.",
      ],
      [
        {
          json: DsymUploadReader.jsonUploadOf({
            symbolFiles: [cliFile(), cliFile({ debugId: "nope" })],
          }),
        },
        "Symbol file 2 has no binary UUID: 32 hexadecimal digits, with or without dashes.",
      ],
      [
        {
          json: DsymUploadReader.jsonUploadOf({
            symbolFiles: [cliFile({ architecture: undefined })],
          }),
        },
        "Symbol file 1 needs its binaryName and architecture.",
      ],
      [
        {
          json: DsymUploadReader.jsonUploadOf({
            symbolFiles: [cliFile({ symbols: "1 main" })],
          }),
        },
        `The symbols of MyApp (${APP_UUID}) are not a table the OneUptime CLI writes. Upload them again with the CLI, or upload the dSYM itself.`,
      ],
    ];

    for (const [upload, message] of refusals) {
      expect(
        outcomeOf(() => {
          return DsymUploadReader.read(upload);
        }),
      ).toEqual({ refused: message, badData: true });
    }

    // A stripped binary alone names no frame: refused, as it was.
    expect(
      outcomeOf(() => {
        return DsymUploadReader.read({
          json: DsymUploadReader.jsonUploadOf({
            symbolFiles: [
              cliFile({
                debugId: FRAMEWORK_UUID,
                binaryName: "CartKit",
                symbols: encodeAppleSymbols({
                  symbols: [],
                  textEndOffset: 0x1100,
                }),
              }),
            ],
          }),
        });
      }),
    ).toEqual({
      refused: `There are no function symbols in CartKit (${FRAMEWORK_UUID}): a binary stripped before its dSYM is made leaves none.`,
      badData: true,
    });

    // A tiny binary with its one function still reads, and is kept.
    expect(
      DsymUploadReader.read({ parts: [part("Tiny", stripped)] }).map(
        (file: StoredAppleSymbolFile) => {
          return symbolsOf(file.symbols);
        },
      ),
    ).toEqual([[{ offset: 0x1000, name: "main" }]]);
  });
});

describe("the CLI's upload, as its thread is handed it", () => {
  test("each binary's four fields that are text, and nothing else of the body", () => {
    const upload: DsymJsonUpload = DsymUploadReader.jsonUploadOf({
      appName: "storefront-ios",
      padding: "x".repeat(10_000),
      symbolFiles: [
        { ...cliFile(), extra: { nested: [1, 2, 3] } },
        cliFile({ debugId: 42, binaryName: ["MyApp"], symbols: null }),
        "MyApp",
        null,
      ],
    });

    expect(upload).toEqual({
      symbolFiles: [
        {
          debugId: APP_UUID.replace(/-/g, "").toLowerCase(),
          binaryName: "MyApp",
          architecture: "arm64",
          symbols: CLI_TABLE,
        },
        {
          debugId: undefined,
          binaryName: undefined,
          architecture: "arm64",
          symbols: undefined,
        },
        {
          debugId: undefined,
          binaryName: undefined,
          architecture: undefined,
          symbols: undefined,
        },
        {
          debugId: undefined,
          binaryName: undefined,
          architecture: undefined,
          symbols: undefined,
        },
      ],
    });
    expect(copiedAcrossThreads(upload)).toEqual(upload);
  });

  test("what is handed over is read as the body itself is: the same binaries, or the same refusal", () => {
    const tooMany: JSONObject = {
      symbolFiles: Array.from(
        { length: MAX_DSYM_FILES_PER_REQUEST + 1 },
        () => {
          return cliFile();
        },
      ),
    };
    const bodies: Array<unknown> = [
      { symbolFiles: [cliFile()] },
      {
        symbolFiles: [
          cliFile({ binaryName: " MyApp ", architecture: "arm64 " }),
        ],
      },
      { symbolFiles: [cliFile(), cliFile({ debugId: "nope" })] },
      { symbolFiles: [cliFile({ debugId: 42 })] },
      { symbolFiles: [cliFile({ binaryName: ["MyApp"] })] },
      { symbolFiles: [cliFile({ architecture: "" })] },
      { symbolFiles: [cliFile({ symbols: 7 })] },
      { symbolFiles: [cliFile({ symbols: "1 main" })] },
      { symbolFiles: ["MyApp"] },
      { symbolFiles: [null] },
      { symbolFiles: [[cliFile()]] },
      { symbolFiles: [] },
      { symbolFiles: "MyApp" },
      {},
      null,
      "symbolFiles",
      [cliFile()],
      tooMany,
      {
        symbolFiles: Array.from(
          { length: MAX_DSYM_FILES_PER_REQUEST },
          (_: unknown, index: number) => {
            return cliFile({
              debugId: `${index.toString(16).padStart(8, "0")}${"0".repeat(24)}`,
            });
          },
        ),
      },
    ];

    for (const body of bodies) {
      expect([
        body,
        outcomeOf(() => {
          return DsymUploadReader.readSymbolFilesFromJson(
            DsymUploadReader.jsonUploadOf(body),
          );
        }),
      ]).toEqual([
        body,
        outcomeOf(() => {
          return DsymUploadReader.readSymbolFilesFromJson(body);
        }),
      ]);
    }

    // The refusals of a body as a whole are its own, on the request thread.
    expect(
      outcomeOf(() => {
        return DsymUploadReader.jsonUploadOf({});
      }),
    ).toEqual({
      refused:
        "Send symbolFiles, as the OneUptime CLI reads them from your dSYMs, or the dSYMs themselves as multipart file parts.",
      badData: true,
    });
    expect(
      outcomeOf(() => {
        return DsymUploadReader.jsonUploadOf(tooMany);
      }),
    ).toEqual({
      refused: `At most ${MAX_DSYM_FILES_PER_REQUEST} symbol files can be uploaded in one request.`,
      badData: true,
    });
  });
});

describe("why a read failed, told across threads", () => {
  test("an upload that is wrong comes back as one, in its words; anything else as a failure", () => {
    const told: Array<[unknown, DsymReadFailure]> = [
      [
        new BadDataException("notes.txt is empty."),
        { badData: true, message: "notes.txt is empty." },
      ],
      [
        new RangeError("Array buffer allocation failed"),
        { badData: false, message: "Array buffer allocation failed" },
      ],
      ["thrown as text", { badData: false, message: "thrown as text" }],
      [undefined, { badData: false, message: "undefined" }],
    ];

    for (const [error, failure] of told) {
      const described: DsymReadFailure = DsymUploadReader.describeError(error);

      expect(described).toEqual(failure);

      // As the thread's answer is copied to the request thread.
      const revived: Error = DsymUploadReader.reviveError(
        copiedAcrossThreads(described),
      );

      expect(revived.message).toBe(failure.message);
      expect(revived instanceof BadDataException).toBe(failure.badData);
      expect(revived).toBeInstanceOf(Error);
    }

    for (const garbled of [
      undefined,
      null,
      42,
      "notes.txt is empty.",
      {},
      { badData: "true", message: 7 },
    ]) {
      const revived: Error = DsymUploadReader.reviveError(garbled);

      expect(revived).not.toBeInstanceOf(BadDataException);
      expect(revived.message).toBe("The dSYMs could not be read.");
    }
  });
});
