import crypto from "crypto";
import fs from "fs";
import os from "os";
import path from "path";
import { afterEach, describe, expect, test } from "@jest/globals";
import {
  APP_UUID,
  FRAMEWORK_UUID,
  buildAppMachO,
  buildZip,
  dsymBundleEntries,
} from "Common/Tests/Server/Utils/Telemetry/AppleDebugSymbols/MachOFixtures";
import BadDataException from "Common/Types/Exception/BadDataException";
import TooManyRequestsException from "Common/Types/Exception/TooManyRequestsException";
import { StoredAppleSymbolFile } from "Common/Utils/Telemetry/AppleSymbols";
import DsymUploadReader, {
  DsymUpload,
} from "../../../FeatureSet/Telemetry/Utils/Dsym/DsymUploadReader";
import DsymUploadThread, {
  DSYM_UPLOAD_BUSY_RETRY_AFTER_IN_SECONDS,
  DSYM_UPLOAD_READ_TIME_LIMIT_IN_MS,
  DSYM_UPLOAD_WORKER_PATH,
  DsymUploadBusyError,
  DsymUploadThreadOptions,
  MAX_WAITING_DSYM_UPLOADS,
} from "../../../FeatureSet/Telemetry/Utils/Dsym/DsymUploadThread";

/*
 * A dSYM upload, read in a thread of its own (#12289). The real thread is
 * used where what it answers matters: the same tables the request thread
 * stored, and an upload that is wrong refused in the same words. A thread
 * that answers in its messages and does what its upload is named is used
 * where the reading's own workings are tested: one upload at a time, in
 * order; past those that may wait, one more refused with when to send it
 * again; a thread that hangs, ends or answers garbage failing its read
 * alone; and a part's memory handed over, never the memory of others.
 */

const FIXTURES: string = path.join(__dirname, "Fixtures");
const FAKE_THREAD: string = path.join(FIXTURES, "DsymThreadFake.cjs");
const THREAD_THAT_CANNOT_LOAD: string = path.join(
  FIXTURES,
  "DsymThreadCannotLoad.cjs",
);

afterEach(() => {
  DsymUploadThread.configure({});
});

function useFakeThread(options: DsymUploadThreadOptions = {}): void {
  DsymUploadThread.configure({ workerPath: FAKE_THREAD, ...options });
}

// An upload of one part, whose name tells the fake thread what to do.
function uploadNamed(
  originalname: string,
  buffer: Buffer = Buffer.alloc(16, 1),
): DsymUpload {
  return {
    parts: [{ fieldname: "dsym", originalname: originalname, buffer: buffer }],
  };
}

// What the fake thread said it was handed, and when it read it.
interface FakeRead {
  name: string;
  sha256: string;
  bytes: number;
  threadId: number;
  start: number;
  end: number;
}

function fakeReadOf(files: Array<StoredAppleSymbolFile>): FakeRead {
  expect(files).toHaveLength(1);

  const file: StoredAppleSymbolFile = files[0]!;
  const when: { threadId: number; start: number; end: number } = JSON.parse(
    file.architecture,
  );

  return {
    name: file.binaryName,
    sha256: file.symbols,
    bytes: file.symbolCount,
    threadId: when.threadId,
    start: when.start,
    end: when.end,
  };
}

function sha256(bytes: Buffer): string {
  return crypto.createHash("sha256").update(bytes).digest("hex");
}

async function failureOf(read: Promise<unknown>): Promise<Error> {
  try {
    await read;
  } catch (error) {
    return error as Error;
  }

  throw new Error("The read did not fail.");
}

describe("the real thread", () => {
  test("its script is the one the image ships, beside the module that starts it", () => {
    expect(path.basename(DSYM_UPLOAD_WORKER_PATH)).toBe("DsymUploadWorker.cjs");
    expect(path.dirname(DSYM_UPLOAD_WORKER_PATH)).toBe(
      path.dirname(
        require.resolve(
          "../../../FeatureSet/Telemetry/Utils/Dsym/DsymUploadThread",
        ),
      ),
    );
    expect(fs.existsSync(DSYM_UPLOAD_WORKER_PATH)).toBe(true);
  });

  test("reads a zip of dSYMs as the request thread read it: the same tables, byte for byte", async () => {
    const zip: Buffer = buildZip([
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
    const onThisThread: Array<StoredAppleSymbolFile> = DsymUploadReader.read({
      parts: [
        {
          fieldname: "dsym",
          originalname: "dSYMs.zip",
          buffer: Buffer.from(zip),
        },
      ],
    });

    const inItsThread: Array<StoredAppleSymbolFile> =
      await DsymUploadThread.read({
        parts: [{ fieldname: "dsym", originalname: "dSYMs.zip", buffer: zip }],
      });

    expect(inItsThread).toEqual(onThisThread);
    expect(
      inItsThread.map((file: StoredAppleSymbolFile) => {
        return file.debugId;
      }),
    ).toEqual(expect.arrayContaining([APP_UUID, FRAMEWORK_UUID]));
  });

  test("reads the CLI's tables, and a dSYM attached twice is read, its binary kept once", async () => {
    const table: string = DsymUploadReader.read({
      parts: [
        {
          fieldname: "dsym",
          originalname: "MyApp",
          buffer: buildAppMachO({ uuid: APP_UUID }),
        },
      ],
    })[0]!.symbols;
    const json: DsymUpload = {
      json: DsymUploadReader.jsonUploadOf({
        symbolFiles: [
          {
            debugId: APP_UUID,
            architecture: "arm64",
            binaryName: "MyApp",
            symbols: table,
          },
        ],
      }),
    };

    expect(await DsymUploadThread.read(json)).toEqual(
      DsymUploadReader.read(json),
    );

    /*
     * Both parts are one buffer, of memory of its own: handed over once, and
     * both read. Its UUID is kept once, as it was given last.
     */
    const dwarf: Buffer = buildAppMachO({ uuid: APP_UUID });
    const owned: Buffer = Buffer.alloc(dwarf.length);
    dwarf.copy(owned);

    expect(
      await DsymUploadThread.read({
        parts: [
          { fieldname: "dsym", originalname: "MyApp", buffer: owned },
          { fieldname: "dsym", originalname: "MyApp again", buffer: owned },
        ],
      }),
    ).toEqual([
      {
        debugId: APP_UUID,
        architecture: "arm64",
        binaryName: "MyApp again",
        symbols: table,
        symbolCount: expect.any(Number),
      },
    ]);
  });

  test("loads the reader from the App's sources wherever the process was started", async () => {
    const upload: DsymUpload = {
      parts: [
        {
          fieldname: "dsym",
          originalname: "MyApp",
          buffer: buildAppMachO({ uuid: APP_UUID }),
        },
      ],
    };
    const expected: Array<StoredAppleSymbolFile> =
      DsymUploadReader.read(upload);
    const startedIn: string = process.cwd();

    // A folder with no ts-node of its own to find, and no tsconfig.
    process.chdir(os.tmpdir());

    try {
      expect(await DsymUploadThread.read(upload)).toEqual(expected);
    } finally {
      process.chdir(startedIn);
    }
  });

  test("an upload that is wrong is refused as before: a 400, in the reader's words", async () => {
    const notADsym: Error = await failureOf(
      DsymUploadThread.read({
        parts: [
          {
            fieldname: "dsym",
            originalname: "notes.txt",
            buffer: Buffer.from("not a dSYM"),
          },
        ],
      }),
    );

    expect(notADsym).toBeInstanceOf(BadDataException);
    expect(notADsym.message).toBe(
      "notes.txt is neither a dSYM's DWARF file nor a zip of dSYMs.",
    );

    const noUuid: Error = await failureOf(
      DsymUploadThread.read({
        json: DsymUploadReader.jsonUploadOf({
          symbolFiles: [
            { debugId: "nope", architecture: "arm64", binaryName: "MyApp" },
          ],
        }),
      }),
    );

    expect(noUuid).toBeInstanceOf(BadDataException);
    expect(noUuid.message).toBe(
      "Symbol file 1 has no binary UUID: 32 hexadecimal digits, with or without dashes.",
    );
  });
});

describe("one upload at a time", () => {
  test("uploads are read one after another, in the order they came", async () => {
    useFakeThread();

    const reads: Array<Promise<Array<StoredAppleSymbolFile>>> = [
      "slow:150",
      "second",
      "slow:50",
      "fourth",
    ].map((name: string) => {
      return DsymUploadThread.read(uploadNamed(name));
    });

    // One is read; the others wait, held by nothing but their turn.
    expect(DsymUploadThread.getWaitingCount()).toBe(3);

    const read: Array<FakeRead> = (await Promise.all(reads)).map(fakeReadOf);

    expect(
      read.map((each: FakeRead) => {
        return each.name;
      }),
    ).toEqual(["slow:150", "second", "slow:50", "fourth"]);

    for (let index: number = 1; index < read.length; index++) {
      expect(read[index]!.start).toBeGreaterThanOrEqual(read[index - 1]!.end);
    }

    // A thread for each, ended once it answered.
    expect(
      new Set(
        read.map((each: FakeRead) => {
          return each.threadId;
        }),
      ).size,
    ).toBe(4);
    expect(DsymUploadThread.getWaitingCount()).toBe(0);
  });

  test("past the uploads that may wait, one more is refused at once with when to send it again, and the rest are read", async () => {
    useFakeThread();

    expect(MAX_WAITING_DSYM_UPLOADS).toBe(8);
    expect(DSYM_UPLOAD_BUSY_RETRY_AFTER_IN_SECONDS).toBe(10);

    const reads: Array<Promise<Array<StoredAppleSymbolFile>>> = Array.from(
      { length: 1 + MAX_WAITING_DSYM_UPLOADS },
      (_: unknown, index: number) => {
        return DsymUploadThread.read(
          uploadNamed(index === 0 ? "slow:200" : `upload ${index}`),
        );
      },
    );

    expect(DsymUploadThread.getWaitingCount()).toBe(MAX_WAITING_DSYM_UPLOADS);

    const refused: Error = await failureOf(
      DsymUploadThread.read(uploadNamed("one more")),
    );

    expect(refused).toBeInstanceOf(DsymUploadBusyError);
    // Answered 429, as every TooManyRequestsException is.
    expect(refused).toBeInstanceOf(TooManyRequestsException);
    expect((refused as DsymUploadBusyError).retryAfterSeconds).toBe(10);
    expect(refused.message).toBe(
      "OneUptime is reading other dSYM uploads. Send this one again in 10 seconds.",
    );
    // Refused before it waited, so it holds no place.
    expect(DsymUploadThread.getWaitingCount()).toBe(MAX_WAITING_DSYM_UPLOADS);

    expect(
      (await Promise.all(reads)).map(fakeReadOf).map((each: FakeRead) => {
        return each.name;
      }),
    ).toEqual([
      "slow:200",
      ...Array.from(
        { length: MAX_WAITING_DSYM_UPLOADS },
        (_: unknown, index: number) => {
          return `upload ${index + 1}`;
        },
      ),
    ]);

    // Once they are read, the next is taken.
    expect(
      fakeReadOf(await DsymUploadThread.read(uploadNamed("after"))).name,
    ).toBe("after");
  });
});

describe("a thread that fails", () => {
  test("a read that takes longer than its limit is stopped, and fails; the next is read", async () => {
    expect(DSYM_UPLOAD_READ_TIME_LIMIT_IN_MS).toBe(2 * 60 * 1000);

    useFakeThread({ readTimeLimitInMs: 2000 });

    const hung: Promise<Array<StoredAppleSymbolFile>> = DsymUploadThread.read(
      uploadNamed("hang"),
    );
    const next: Promise<Array<StoredAppleSymbolFile>> = DsymUploadThread.read(
      uploadNamed("next"),
    );

    expect((await failureOf(hung)).message).toBe(
      "Reading the dSYMs took longer than 2 seconds, and was stopped.",
    );
    expect(fakeReadOf(await next).name).toBe("next");
  });

  test("a thread that ends before it answers, or answers what cannot be read, fails its read alone", async () => {
    useFakeThread();

    const ended: Promise<Array<StoredAppleSymbolFile>> = DsymUploadThread.read(
      uploadNamed("exit"),
    );
    const garbled: Promise<Array<StoredAppleSymbolFile>> =
      DsymUploadThread.read(uploadNamed("garbage"));
    const next: Promise<Array<StoredAppleSymbolFile>> = DsymUploadThread.read(
      uploadNamed("next"),
    );

    const endedError: Error = await failureOf(ended);

    expect(endedError).not.toBeInstanceOf(BadDataException);
    expect(endedError.message).toBe(
      "The dSYMs could not be read: their thread ended (exit code 3) before it answered.",
    );

    const garbledError: Error = await failureOf(garbled);

    expect(garbledError).not.toBeInstanceOf(BadDataException);
    expect(garbledError.message).toBe(
      "The dSYMs could not be read: their thread answered what could not be read.",
    );
    expect(fakeReadOf(await next).name).toBe("next");
  });

  test("a thread that cannot load what it reads with, or cannot start, fails its read; the next is read", async () => {
    DsymUploadThread.configure({ workerPath: THREAD_THAT_CANNOT_LOAD });

    const cannotLoad: Error = await failureOf(
      DsymUploadThread.read(uploadNamed("MyApp")),
    );

    expect(cannotLoad).not.toBeInstanceOf(BadDataException);
    expect(cannotLoad.message).toBe(
      "The dSYMs could not be read: their thread failed (Cannot find module './DsymUploadReader').",
    );

    // Node refuses a thread's script named neither absolutely nor from "./".
    DsymUploadThread.configure({ workerPath: "DsymUploadWorker.cjs" });

    const cannotStart: Error = await failureOf(
      DsymUploadThread.read(uploadNamed("MyApp")),
    );

    expect(cannotStart.message).toMatch(
      /^The dSYMs could not be read: their thread did not start \(.+\)\.$/,
    );

    useFakeThread();

    expect(
      fakeReadOf(await DsymUploadThread.read(uploadNamed("next"))).name,
    ).toBe("next");
    expect(DsymUploadThread.getWaitingCount()).toBe(0);
  });
});

describe("a part's bytes", () => {
  test("are handed over when the request holds them in memory of their own: moved, not copied", async () => {
    useFakeThread();

    const owned: Buffer = Buffer.alloc(64 * 1024, 7);
    const expected: string = sha256(owned);

    expect(owned.byteOffset).toBe(0);
    expect(owned.buffer.byteLength).toBe(owned.length);

    const read: FakeRead = fakeReadOf(
      await DsymUploadThread.read(uploadNamed("owned", owned)),
    );

    expect(read.sha256).toBe(expected);
    expect(read.bytes).toBe(64 * 1024);
    // The request's view of them is empty now: they are the thread's.
    expect(owned.buffer.byteLength).toBe(0);
    expect(owned.length).toBe(0);
  });

  test("are copied when they share memory with other buffers - Node's pool, or a slice - which is left as it was", async () => {
    useFakeThread();

    const pooled: Buffer = Buffer.from("a small dSYM part, in Node's pool");
    const neighbour: Buffer = Buffer.from("another buffer in the same pool");

    expect(pooled.buffer.byteLength).toBeGreaterThan(pooled.length);

    const fromPool: FakeRead = fakeReadOf(
      await DsymUploadThread.read(uploadNamed("pooled", pooled)),
    );

    expect(fromPool.sha256).toBe(sha256(pooled));
    expect(pooled.toString()).toBe("a small dSYM part, in Node's pool");
    expect(neighbour.toString()).toBe("another buffer in the same pool");
    expect(pooled.buffer.byteLength).toBeGreaterThan(0);

    const whole: Buffer = Buffer.alloc(8192, 3);
    const slice: Buffer = whole.subarray(100, 100 + 4096);

    const fromSlice: FakeRead = fakeReadOf(
      await DsymUploadThread.read(uploadNamed("slice", slice)),
    );

    expect(fromSlice.sha256).toBe(sha256(Buffer.alloc(4096, 3)));
    expect(fromSlice.bytes).toBe(4096);
    expect(whole.length).toBe(8192);
    expect(
      whole.every((byte: number) => {
        return byte === 3;
      }),
    ).toBe(true);
  });
});
