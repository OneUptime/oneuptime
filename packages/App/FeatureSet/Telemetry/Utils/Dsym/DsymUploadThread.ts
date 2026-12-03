import TooManyRequestsException from "Common/Types/Exception/TooManyRequestsException";
import { StoredAppleSymbolFile } from "Common/Utils/Telemetry/AppleSymbols";
import fs from "fs";
import path from "path";
// Node's own timers, which unref: a read never keeps a process alive.
import timers from "timers";
import { types } from "util";
import { Worker } from "worker_threads";
import DsymUploadReader, {
  DsymJsonUpload,
  DsymUpload,
  UploadedFilePart,
} from "./DsymUploadReader";

/*
 * A dSYM UPLOAD, READ IN A THREAD OF ITS OWN (#12289).
 *
 * Reading a dSYM upload is CPU and nothing else (DsymUploadReader): a zip of
 * DWARF files inflated and checksummed, each file's symbol table read and
 * sorted, every table written as OneUptime stores it. For a 300 MiB dSYM of
 * 400,000 symbols that is 1.4 seconds, and on the App's event loop
 * everything else on the pod - the dashboard's API, OTLP ingest, health
 * checks - waited for it. Here each upload is read in a worker thread
 * started for it (DsymUploadWorker.cjs), at a lower priority than the
 * request thread. The request thread hands the upload over and gets back
 * each binary's stored table, a string, which it stores. What the reading
 * held - the inflated DWARF, one file at a time - goes when the thread ends,
 * as soon as it has answered.
 *
 * One upload is read at a time, in the order they came: the reading takes
 * one core at most, and the memory of one read. At most
 * MAX_WAITING_DSYM_UPLOADS wait behind it. One more is refused with a 429
 * (DsymUploadBusyError) that says when to send it again, rather than held
 * in memory. A read that takes longer than DSYM_UPLOAD_READ_TIME_LIMIT_IN_MS
 * ends its thread, and fails.
 *
 * The thread runs what the App runs: the JavaScript the image compiled
 * (TsNode/Precompile.js), with the flags the App started with. From the
 * TypeScript sources it loads them through ts-node, as the compatible
 * endpoints' translation threads do (CompatibleTranslationPool).
 */

export const DSYM_UPLOAD_WORKER_PATH: string = path.join(
  __dirname,
  "DsymUploadWorker.cjs",
);

/*
 * Uploads that may wait behind the one being read: a CI matrix uploading at
 * once gets in, and at most nine are held - 450 MB, at the 50 MB a request
 * may send.
 */
export const MAX_WAITING_DSYM_UPLOADS: number = 8;

// How long a refused upload is told to wait before it is sent again.
export const DSYM_UPLOAD_BUSY_RETRY_AFTER_IN_SECONDS: number = 10;

/*
 * Far more than a read takes - the largest upload, 512 MiB of DWARF, reads
 * in a few seconds - so only a thread that will never answer is stopped.
 */
export const DSYM_UPLOAD_READ_TIME_LIMIT_IN_MS: number = 2 * 60 * 1000;

// The reader as the image compiles it, beside this module.
const COMPILED_READER_PATH: string = path.join(
  __dirname,
  "DsymUploadReader.js",
);

// The App package: its ts-node and tsconfig, for a thread run from sources.
const APP_ROOT: string = path.resolve(__dirname, "..", "..", "..", "..");

// Too many uploads wait already: sent again in a few seconds, it is read.
export class DsymUploadBusyError extends TooManyRequestsException {
  public readonly retryAfterSeconds: number =
    DSYM_UPLOAD_BUSY_RETRY_AFTER_IN_SECONDS;

  public constructor() {
    super(
      `OneUptime is reading other dSYM uploads. Send this one again in ${DSYM_UPLOAD_BUSY_RETRY_AFTER_IN_SECONDS} seconds.`,
    );
  }
}

export interface DsymUploadThreadOptions {
  // Another thread speaking the same messages: tests.
  workerPath?: string | undefined;
  readTimeLimitInMs?: number | undefined;
  maxWaitingUploads?: number | undefined;
}

// A file part as the thread is handed it: its bytes moved, not copied.
interface HandedOverPart {
  fieldname: string;
  originalname: string;
  bytes: ArrayBuffer | null;
}

type HandedOverUpload =
  | { parts: Array<HandedOverPart> }
  | { json: DsymJsonUpload };

/*
 * What a thread threw or said: an Error's message, or whatever else it was.
 * Not instanceof Error: the thread's error may come from another realm.
 */
function messageOf(error: unknown): string {
  const message: unknown =
    error && typeof error === "object"
      ? (error as { message?: unknown }).message
      : undefined;

  return typeof message === "string" ? message : String(error);
}

function isStoredFile(value: unknown): value is StoredAppleSymbolFile {
  const file: Record<string, unknown> =
    value && typeof value === "object"
      ? (value as Record<string, unknown>)
      : {};

  return (
    typeof file["debugId"] === "string" &&
    typeof file["architecture"] === "string" &&
    typeof file["binaryName"] === "string" &&
    typeof file["symbols"] === "string" &&
    typeof file["symbolCount"] === "number"
  );
}

/*
 * A part's bytes as memory of their own to hand over. A part the request
 * holds in memory of its own (multer's, for any part over 4 KiB) is moved
 * as it is: the request is done with it. One that shares memory with other
 * buffers (Node's pool) is copied first, so the pool is never taken away.
 * Checked with util.types, not instanceof: a buffer may be of another
 * realm (Jest's).
 */
function handOverBytes(
  buffer: Buffer | undefined,
  transferList: Array<ArrayBuffer>,
): ArrayBuffer | null {
  if (
    !buffer ||
    !ArrayBuffer.isView(buffer) ||
    !types.isArrayBuffer(buffer.buffer)
  ) {
    return null;
  }

  let bytes: ArrayBuffer;

  if (
    buffer.byteOffset === 0 &&
    buffer.byteLength === buffer.buffer.byteLength
  ) {
    bytes = buffer.buffer;
  } else {
    const copy: Uint8Array = new Uint8Array(buffer.byteLength);
    copy.set(buffer);
    bytes = copy.buffer as ArrayBuffer;
  }

  if (!transferList.includes(bytes)) {
    transferList.push(bytes);
  }

  return bytes;
}

export default class DsymUploadThread {
  private static options: DsymUploadThreadOptions = {};
  private static isReading: boolean = false;
  // The uploads waiting, in the order they came: each starts when called.
  private static waiting: Array<() => void> = [];

  // Test seam: other limits, or another worker.
  public static configure(options: DsymUploadThreadOptions): void {
    DsymUploadThread.options = { ...options };
  }

  // Uploads waiting behind the one being read (tests).
  public static getWaitingCount(): number {
    return DsymUploadThread.waiting.length;
  }

  /*
   * Each binary the upload names, with its symbols as OneUptime stores
   * them, read in a thread once the uploads before it are. Throws
   * DsymUploadBusyError when too many wait already, a BadDataException
   * with what is wrong with an upload that cannot be read, and an Error
   * when the thread itself failed.
   */
  public static async read(
    upload: DsymUpload,
  ): Promise<Array<StoredAppleSymbolFile>> {
    await DsymUploadThread.takeTurn();

    try {
      return await DsymUploadThread.readInThread(upload);
    } finally {
      DsymUploadThread.passTurn();
    }
  }

  private static async takeTurn(): Promise<void> {
    if (!DsymUploadThread.isReading) {
      DsymUploadThread.isReading = true;
      return;
    }

    if (
      DsymUploadThread.waiting.length >=
      (DsymUploadThread.options.maxWaitingUploads ?? MAX_WAITING_DSYM_UPLOADS)
    ) {
      throw new DsymUploadBusyError();
    }

    await new Promise<void>((resolve: () => void): void => {
      DsymUploadThread.waiting.push(resolve);
    });
  }

  // The next upload's turn, or nobody's.
  private static passTurn(): void {
    const next: (() => void) | undefined = DsymUploadThread.waiting.shift();

    if (next) {
      next();
      return;
    }

    DsymUploadThread.isReading = false;
  }

  private static readInThread(
    upload: DsymUpload,
  ): Promise<Array<StoredAppleSymbolFile>> {
    const transferList: Array<ArrayBuffer> = [];
    const handedOver: HandedOverUpload =
      "parts" in upload
        ? {
            parts: upload.parts.map(
              (part: UploadedFilePart): HandedOverPart => {
                return {
                  fieldname:
                    typeof part.fieldname === "string" ? part.fieldname : "",
                  originalname:
                    typeof part.originalname === "string"
                      ? part.originalname
                      : "",
                  bytes: handOverBytes(part.buffer, transferList),
                };
              },
            ),
          }
        : { json: upload.json };

    return new Promise<Array<StoredAppleSymbolFile>>(
      (
        resolve: (files: Array<StoredAppleSymbolFile>) => void,
        reject: (error: Error) => void,
      ): void => {
        let worker: Worker;

        try {
          worker = new Worker(
            DsymUploadThread.options.workerPath || DSYM_UPLOAD_WORKER_PATH,
            {
              ...DsymUploadThread.threadOptions(),
              workerData: handedOver,
              transferList: transferList,
            },
          );
        } catch (error) {
          reject(
            new Error(
              `The dSYMs could not be read: their thread did not start (${messageOf(error)}).`,
            ),
          );
          return;
        }

        worker.unref();

        let isSettled: boolean = false;
        let timer: NodeJS.Timeout | null = null;

        const settle: (answer: () => void) => void = (
          answer: () => void,
        ): void => {
          if (isSettled) {
            return;
          }

          isSettled = true;

          if (timer) {
            timers.clearTimeout(timer);
          }

          // Answered or failed: what it read goes with it.
          void worker.terminate().catch((): void => {
            // Already ended.
          });
          answer();
        };

        const limitInMs: number =
          DsymUploadThread.options.readTimeLimitInMs ??
          DSYM_UPLOAD_READ_TIME_LIMIT_IN_MS;

        timer = timers.setTimeout((): void => {
          settle((): void => {
            reject(
              new Error(
                `Reading the dSYMs took longer than ${Math.round(limitInMs / 1000)} seconds, and was stopped.`,
              ),
            );
          });
        }, limitInMs);
        timer.unref();

        worker.on("message", (message: unknown): void => {
          settle((): void => {
            const answer: Record<string, unknown> =
              message && typeof message === "object"
                ? (message as Record<string, unknown>)
                : {};
            const files: unknown = answer["files"];

            if (
              answer["ok"] === true &&
              Array.isArray(files) &&
              files.every(isStoredFile)
            ) {
              resolve(files);
              return;
            }

            reject(
              answer["ok"] === false
                ? DsymUploadReader.reviveError(answer["error"])
                : new Error(
                    "The dSYMs could not be read: their thread answered what could not be read.",
                  ),
            );
          });
        });
        worker.on("messageerror", (error: unknown): void => {
          settle((): void => {
            reject(
              new Error(
                `The dSYMs could not be read: their thread's answer could not be read (${messageOf(error)}).`,
              ),
            );
          });
        });
        worker.on("error", (error: unknown): void => {
          settle((): void => {
            reject(
              new Error(
                `The dSYMs could not be read: their thread failed (${messageOf(error)}).`,
              ),
            );
          });
        });
        worker.on("exit", (code: number): void => {
          settle((): void => {
            reject(
              new Error(
                `The dSYMs could not be read: their thread ended (exit code ${code}) before it answered.`,
              ),
            );
          });
        });
      },
    );
  }

  /*
   * How a thread loads the TypeScript it runs: the image's is compiled
   * beside it, and the thread starts with the App's own flags (the source
   * maps its start command requires first); development's runs under
   * ts-node's hook, which a thread inherits; anywhere else (tests, scripts
   * run from sources) the thread is handed the App's ts-node and tsconfig,
   * wherever it was started from.
   */
  private static threadOptions(): {
    execArgv?: Array<string>;
    env?: NodeJS.ProcessEnv;
  } {
    if (fs.existsSync(COMPILED_READER_PATH)) {
      return {};
    }

    if (
      process.execArgv.some((argument: string): boolean => {
        return argument.includes("ts-node");
      })
    ) {
      return {};
    }

    return {
      execArgv: [
        "--require",
        path.join(
          APP_ROOT,
          "node_modules",
          "ts-node",
          "register",
          "transpile-only.js",
        ),
      ],
      env: {
        ...process.env,
        TS_NODE_PROJECT: path.join(APP_ROOT, "tsconfig.json"),
        TS_NODE_TRANSPILE_ONLY: "true",
        TS_NODE_FILES: "false",
      },
    };
  }
}
