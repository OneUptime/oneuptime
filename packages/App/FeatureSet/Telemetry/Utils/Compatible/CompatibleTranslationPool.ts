import fs from "fs";
import path from "path";
import { Worker } from "worker_threads";
import logger from "Common/Server/Utils/Logger";
import { TELEMETRY_COMPATIBLE_INGEST_THREADS } from "../../Config";
import CompatibleTranslation, {
  CompatibleStagedSignal,
  CompatibleTranslationFailure,
  CompatibleTranslationResult,
  CompatibleTranslationTask,
} from "./CompatibleTranslation";
import { CompatibleQueueUnavailableError } from "./CompatibleIngestFailure";

/*
 * THE COMPATIBLE ENDPOINTS' TRANSLATION THREADS (#12278).
 *
 * A compatible endpoint's request is translated in a thread
 * (CompatibleTranslationWorker.cjs, CompatibleTranslation), not on the
 * request thread: the request thread reads the body, hands it over, and
 * queues and answers what comes back. Threads start as requests come and
 * there is none free, up to TELEMETRY_COMPATIBLE_INGEST_THREADS, and stop
 * once they have had nothing to do for a minute; each translates one
 * request at a time. A body is handed over, not shared: copied once into
 * memory of its own, which goes to the thread.
 *
 * Requests that find every thread busy wait their turn, in order, and
 * large bodies are translated one at a time (MAX_IN_FLIGHT_BYTES), as the
 * request thread translated every body, so the pod's memory at its peak
 * stays what it was. Past MAX_QUEUED_BYTES of bodies waiting (as sent), a
 * request is answered as a full queue is - 503, which every one of these
 * clients retries - rather than held in memory the pod may not have: the
 * request thread now reads bodies as fast as they come, where a request
 * thread busy translating left them to wait in the socket.
 *
 * Translating on the request thread (as before) is what a setting of 0
 * threads asks for, and what the pool falls back to if a thread cannot
 * start at all (a packaging fault, which it logs): slower for the pod's
 * other requests, but nothing is refused for it. A thread that stops while
 * translating (its heap ran out) fails that request alone, which the error
 * handler answers with a 500 - its client sends it again - and a new
 * thread takes the next.
 */

export const COMPATIBLE_TRANSLATION_WORKER_PATH: string = path.join(
  __dirname,
  "CompatibleTranslationWorker.cjs",
);

// The translation module as the image compiles it, beside its TypeScript.
const COMPILED_TRANSLATION_PATH: string = path.join(
  __dirname,
  "CompatibleTranslation.js",
);

// The App package: its ts-node and tsconfig, for a thread run from sources.
const APP_ROOT: string = path.resolve(__dirname, "..", "..", "..", "..");

/*
 * Bodies waiting for a thread, in bytes as sent, past which a request is
 * refused with a 503: a few seconds of a busy pod's remote writes (a
 * 2,000-sample one is about 75 KB), and room for any one body (32 MiB at
 * most), which is taken whenever nothing else waits.
 */
export const MAX_QUEUED_BYTES: number = 64 * 1024 * 1024;

/*
 * Bodies being translated at once, in bytes as sent, past which the next
 * waits for one to finish. A body's translation holds many times its size
 * in objects - hundreds of megabytes for one near remote write's 32 MiB -
 * so large bodies are translated one at a time, as the request thread
 * translated every body, and only small ones side by side: a pod's memory
 * at its peak stays what it was. Ordinary requests are far below it (a
 * 2,000-sample remote write is about 75 KB; Promtail sends at most 1 MiB).
 */
export const MAX_IN_FLIGHT_BYTES: number = 8 * 1024 * 1024;

export const IDLE_TIMEOUT_MS: number = 60 * 1000;

/*
 * How long a thread may take to start: the image's starts in well under a
 * second; one run from sources compiles its TypeScript first.
 */
export const START_TIMEOUT_MS: number = 2 * 60 * 1000;

// At most one warning a minute that requests are refused for a full queue.
const REFUSAL_WARNING_INTERVAL_MS: number = 60 * 1000;

export interface CompatibleTranslationPoolOptions {
  // Threads at most; 0 translates on the request thread.
  threads: number;
  maxQueuedBytes?: number | undefined;
  maxInFlightBytes?: number | undefined;
  idleTimeoutMs?: number | undefined;
  startTimeoutMs?: number | undefined;
  // Another thread speaking the same messages: tests.
  workerPath?: string | undefined;
}

interface PendingTranslation {
  id: number;
  task: CompatibleTranslationTask;
  body: Buffer;
  resolve: (result: CompatibleTranslationResult) => void;
  reject: (error: Error) => void;
}

interface TranslationThread {
  worker: Worker;
  isReady: boolean;
  // Ended by the pool (idle, closed): its exit is no fault.
  isStopping: boolean;
  current: PendingTranslation | null;
  idleTimer: NodeJS.Timeout | null;
  startTimer: NodeJS.Timeout | null;
}

// A staged signal as it comes back from a thread: its body handed over.
type PostedSignal = Omit<CompatibleStagedSignal, "body"> & {
  body: ArrayBuffer | Uint8Array;
};

type ThreadMessage =
  | { type: "ready" }
  | {
      id: number;
      ok: true;
      result: Omit<CompatibleTranslationResult, "signals"> & {
        signals: Array<PostedSignal>;
      };
    }
  | { id: number; ok: false; error: CompatibleTranslationFailure };

export class CompatibleTranslationPool {
  private readonly maxThreads: number;
  private readonly maxQueuedBytes: number;
  private readonly maxInFlightBytes: number;
  private readonly idleTimeoutMs: number;
  private readonly startTimeoutMs: number;
  private readonly workerPath: string;
  private readonly threads: Array<TranslationThread> = [];
  private readonly queue: Array<PendingTranslation> = [];
  private queuedBytesWaiting: number = 0;
  private inFlightBytes: number = 0;
  private nextId: number = 1;
  private hasThreadFailedToStart: boolean = false;
  private isClosed: boolean = false;
  private lastRefusalWarningAt: number = 0;

  public constructor(options: CompatibleTranslationPoolOptions) {
    this.maxThreads = Math.max(0, Math.floor(options.threads));
    this.maxQueuedBytes = options.maxQueuedBytes ?? MAX_QUEUED_BYTES;
    this.maxInFlightBytes = options.maxInFlightBytes ?? MAX_IN_FLIGHT_BYTES;
    this.idleTimeoutMs = options.idleTimeoutMs ?? IDLE_TIMEOUT_MS;
    this.startTimeoutMs = options.startTimeoutMs ?? START_TIMEOUT_MS;
    this.workerPath = options.workerPath ?? COMPATIBLE_TRANSLATION_WORKER_PATH;
  }

  // Whether requests are translated on the request thread.
  public get isInline(): boolean {
    return this.maxThreads === 0 || this.hasThreadFailedToStart;
  }

  // Threads running or starting.
  public get threadCount(): number {
    return this.threads.length;
  }

  // Bodies waiting for a thread, in bytes as sent.
  public get queuedBytes(): number {
    return this.queuedBytesWaiting;
  }

  // Bodies being translated in threads, in bytes as sent.
  public get translatingBytes(): number {
    return this.inFlightBytes;
  }

  public async translate(
    task: CompatibleTranslationTask,
    body: Buffer,
  ): Promise<CompatibleTranslationResult> {
    if (this.isInline || this.isClosed) {
      return await CompatibleTranslation.translate(task, body);
    }

    if (
      this.queue.length > 0 &&
      this.queuedBytesWaiting + body.length > this.maxQueuedBytes
    ) {
      this.warnOfRefusal();
      throw new CompatibleQueueUnavailableError();
    }

    return await new Promise<CompatibleTranslationResult>(
      (
        resolve: (result: CompatibleTranslationResult) => void,
        reject: (error: Error) => void,
      ): void => {
        this.queue.push({
          id: this.nextId++,
          task: task,
          body: body,
          resolve: resolve,
          reject: reject,
        });
        this.queuedBytesWaiting += body.length;
        this.dispatch();
      },
    );
  }

  /*
   * Stops every thread. A request still waiting is translated on the
   * request thread; one a thread was translating fails.
   */
  public async close(): Promise<void> {
    this.isClosed = true;

    const stopping: Array<Promise<number>> = [];

    for (const thread of [...this.threads]) {
      thread.isStopping = true;
      this.clearTimers(thread);
      stopping.push(thread.worker.terminate());
    }

    this.translateWaitingInline();
    await Promise.all(stopping);
  }

  private dispatch(): void {
    if (this.isInline || this.isClosed) {
      this.translateWaitingInline();
      return;
    }

    while (this.queue.length > 0 && this.mayTranslateNext()) {
      const thread: TranslationThread | undefined = this.threads.find(
        (candidate: TranslationThread): boolean => {
          return (
            candidate.isReady && !candidate.isStopping && !candidate.current
          );
        },
      );

      if (!thread) {
        break;
      }

      const pending: PendingTranslation = this.queue.shift()!;
      this.queuedBytesWaiting -= pending.body.length;
      this.send(thread, pending);
    }

    if (this.queue.length === 0 || !this.mayTranslateNext()) {
      return;
    }

    // As many threads as requests left waiting, up to the most there may be.
    let starting: number = this.threads.filter(
      (thread: TranslationThread): boolean => {
        return !thread.isReady && !thread.isStopping;
      },
    ).length;

    while (
      this.queue.length > starting &&
      this.threads.length < this.maxThreads &&
      !this.isInline
    ) {
      this.startThread();
      starting++;
    }
  }

  /*
   * Whether the next request waiting may be translated beside those being
   * translated now: large bodies one at a time (MAX_IN_FLIGHT_BYTES).
   */
  private mayTranslateNext(): boolean {
    const next: PendingTranslation | undefined = this.queue[0];

    return (
      !next ||
      this.inFlightBytes === 0 ||
      this.inFlightBytes + next.body.length <= this.maxInFlightBytes
    );
  }

  private send(thread: TranslationThread, pending: PendingTranslation): void {
    if (thread.idleTimer) {
      clearTimeout(thread.idleTimer);
      thread.idleTimer = null;
    }

    thread.current = pending;
    this.inFlightBytes += pending.body.length;

    // The body's own copy, handed over: the request keeps its Buffer.
    const body: ArrayBuffer = new ArrayBuffer(pending.body.length);
    new Uint8Array(body).set(pending.body);

    try {
      thread.worker.postMessage(
        { id: pending.id, task: pending.task, body: body },
        [body],
      );
    } catch (error) {
      this.finish(thread);
      pending.reject(error as Error);
      this.scheduleIdleStop(thread);
    }
  }

  // A thread's request answered, or given up on.
  private finish(thread: TranslationThread): void {
    if (thread.current) {
      this.inFlightBytes -= thread.current.body.length;
      thread.current = null;
    }
  }

  private startThread(): void {
    let worker: Worker;

    try {
      worker = new Worker(this.workerPath, {
        ...CompatibleTranslationPool.threadOptions(),
        stdout: false,
        stderr: false,
      });
    } catch (error) {
      this.giveUpOnThreads(error as Error);
      return;
    }

    worker.unref();

    const thread: TranslationThread = {
      worker: worker,
      isReady: false,
      isStopping: false,
      current: null,
      idleTimer: null,
      startTimer: null,
    };

    this.threads.push(thread);

    thread.startTimer = setTimeout((): void => {
      thread.startTimer = null;

      if (!thread.isReady) {
        this.onThreadStopped(
          thread,
          new Error(
            `it did not start within ${Math.round(this.startTimeoutMs / 1000)} seconds`,
          ),
        );
        void worker.terminate();
      }
    }, this.startTimeoutMs);
    thread.startTimer.unref();

    worker.on("message", (message: ThreadMessage): void => {
      this.onThreadMessage(thread, message);
    });
    worker.on("error", (error: Error): void => {
      this.onThreadStopped(thread, error);
    });
    worker.on("exit", (code: number): void => {
      this.onThreadStopped(thread, new Error(`it exited with code ${code}`));
    });
  }

  private onThreadMessage(
    thread: TranslationThread,
    message: ThreadMessage,
  ): void {
    if ("type" in message) {
      if (message.type === "ready" && this.threads.includes(thread)) {
        thread.isReady = true;

        if (thread.startTimer) {
          clearTimeout(thread.startTimer);
          thread.startTimer = null;
        }

        this.dispatch();
        this.scheduleIdleStop(thread);
      }

      return;
    }

    const pending: PendingTranslation | null = thread.current;

    if (!pending || pending.id !== message.id) {
      return;
    }

    this.finish(thread);

    if (message.ok) {
      pending.resolve({
        ...message.result,
        signals: message.result.signals.map(
          (signal: PostedSignal): CompatibleStagedSignal => {
            return {
              ...signal,
              body: CompatibleTranslationPool.toBuffer(signal.body),
            };
          },
        ),
      });
    } else {
      pending.reject(CompatibleTranslation.reviveError(message.error));
    }

    this.dispatch();
    this.scheduleIdleStop(thread);
  }

  private onThreadStopped(thread: TranslationThread, reason: Error): void {
    const index: number = this.threads.indexOf(thread);

    if (index === -1) {
      return;
    }

    this.threads.splice(index, 1);
    this.clearTimers(thread);

    if (!thread.isReady && !thread.isStopping) {
      this.giveUpOnThreads(reason);
      return;
    }

    const pending: PendingTranslation | null = thread.current;
    this.finish(thread);

    if (pending) {
      pending.reject(
        new Error(
          `The translation thread stopped while it translated this request: ${reason.message}`,
        ),
      );
    }

    if (!thread.isStopping) {
      logger.error(
        `Compatible ingest: a translation thread stopped (${reason.message}); the next request starts another.`,
      );
    }

    this.dispatch();
  }

  /*
   * A thread that could not start at all: requests are translated on the
   * request thread from now on, as they were before the threads.
   */
  private giveUpOnThreads(reason: Error): void {
    if (!this.hasThreadFailedToStart) {
      logger.error(
        `Compatible ingest: a translation thread could not start (${reason.message}); requests are translated on the request thread instead.`,
      );
    }

    this.hasThreadFailedToStart = true;

    for (const thread of this.threads) {
      if (!thread.current) {
        thread.isStopping = true;
        this.clearTimers(thread);
        void thread.worker.terminate();
      }
    }

    this.translateWaitingInline();
  }

  private translateWaitingInline(): void {
    while (this.queue.length > 0) {
      const pending: PendingTranslation = this.queue.shift()!;
      this.queuedBytesWaiting -= pending.body.length;

      CompatibleTranslation.translate(pending.task, pending.body).then(
        pending.resolve,
        pending.reject,
      );
    }
  }

  private scheduleIdleStop(thread: TranslationThread): void {
    if (
      thread.current ||
      thread.isStopping ||
      thread.idleTimer ||
      !this.threads.includes(thread)
    ) {
      return;
    }

    thread.idleTimer = setTimeout((): void => {
      thread.idleTimer = null;

      if (thread.current || thread.isStopping) {
        return;
      }

      thread.isStopping = true;
      void thread.worker.terminate();
    }, this.idleTimeoutMs);
    thread.idleTimer.unref();
  }

  private clearTimers(thread: TranslationThread): void {
    if (thread.idleTimer) {
      clearTimeout(thread.idleTimer);
      thread.idleTimer = null;
    }

    if (thread.startTimer) {
      clearTimeout(thread.startTimer);
      thread.startTimer = null;
    }
  }

  private warnOfRefusal(): void {
    const now: number = Date.now();

    if (now - this.lastRefusalWarningAt < REFUSAL_WARNING_INTERVAL_MS) {
      return;
    }

    this.lastRefusalWarningAt = now;
    logger.warn(
      `Compatible ingest: ${this.queue.length} requests (${this.queuedBytesWaiting} bytes) wait for a translation thread; new ones are answered 503 until they go down. Raise TELEMETRY_COMPATIBLE_INGEST_THREADS on a pod with cores to spare, or run more ingest pods.`,
    );
  }

  /*
   * How a thread loads the TypeScript it runs: the image's is compiled
   * beside it, and development's runs under ts-node's hook, which a thread
   * inherits; anywhere else (tests, scripts run from sources) the thread is
   * handed the hook.
   */
  private static threadOptions(): {
    execArgv?: Array<string>;
    env?: NodeJS.ProcessEnv;
  } {
    if (fs.existsSync(COMPILED_TRANSLATION_PATH)) {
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

  private static toBuffer(body: ArrayBuffer | Uint8Array): Buffer {
    if (body instanceof Uint8Array) {
      return Buffer.from(body.buffer, body.byteOffset, body.byteLength);
    }

    return Buffer.from(body);
  }
}

/*
 * The process's pool, which the compatible endpoints translate with.
 */
export default class CompatibleTranslator {
  private static pool: CompatibleTranslationPool =
    new CompatibleTranslationPool({
      threads: TELEMETRY_COMPATIBLE_INGEST_THREADS,
    });

  public static async translate(
    task: CompatibleTranslationTask,
    body: Buffer,
  ): Promise<CompatibleTranslationResult> {
    return await CompatibleTranslator.pool.translate(task, body);
  }

  /*
   * Tests: translate with another pool. The one before it is returned as
   * it is - closing it, if it ran threads, is the caller's to do.
   */
  public static usePool(
    pool: CompatibleTranslationPool,
  ): CompatibleTranslationPool {
    const previous: CompatibleTranslationPool = CompatibleTranslator.pool;

    CompatibleTranslator.pool = pool;

    return previous;
  }

  public static getPool(): CompatibleTranslationPool {
    return CompatibleTranslator.pool;
  }
}
