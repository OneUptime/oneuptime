import { beforeAll, describe, expect, test } from "@jest/globals";
import { SpawnSyncReturns, spawnSync } from "child_process";
import path from "path";
import type { DsymUploadEventLoopMeasurement } from "./DsymUploadEventLoopChild";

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
 *
 * The thread measured is a Node process's of its own
 * (DsymUploadEventLoopChild.ts, loaded as the containers load the code:
 * ts-node, transpile only), not Jest's worker's. That thread carries the
 * test files the worker ran before this one too - by the middle of a shard,
 * gigabytes of heap, whose collection can land in the upload's window, and
 * what those files left running - and its CPU was counted as the upload's:
 * 101 and 132 ms on CI's shard 4/10, where the upload's own is about 10.
 */

const APP_ROOT: string = path.resolve(__dirname, "..", "..", "..");
const CHILD: string = path.join(__dirname, "DsymUploadEventLoopChild.ts");
const RESULTS_PREFIX: string = "DSYM_UPLOAD_EVENT_LOOP ";

// An app of 150,000 functions and a framework of 50,000, with 48 MiB of DWARF.
const APP_FUNCTIONS: number = 150_000;
const FRAMEWORK_FUNCTIONS: number = 50_000;

let measurement: DsymUploadEventLoopMeasurement | null = null;
let childOutput: string = "";

beforeAll(() => {
  const child: SpawnSyncReturns<string> = spawnSync(
    process.execPath,
    [
      "--require",
      "ts-node/register",
      CHILD,
      String(APP_FUNCTIONS),
      String(FRAMEWORK_FUNCTIONS),
    ],
    {
      cwd: APP_ROOT,
      env: {
        ...process.env,
        TS_NODE_TRANSPILE_ONLY: "1",
        TS_NODE_PROJECT: path.join(APP_ROOT, "tsconfig.json"),
      },
      encoding: "utf8",
      timeout: 240_000,
    },
  );

  childOutput = `${child.stdout ?? ""}${child.stderr ?? ""}`;

  const line: string | undefined = (child.stdout ?? "")
    .split("\n")
    .find((candidate: string): boolean => {
      return candidate.startsWith(RESULTS_PREFIX);
    });

  measurement = line
    ? (JSON.parse(
        line.substring(RESULTS_PREFIX.length),
      ) as DsymUploadEventLoopMeasurement)
    : null;
}, 300_000);

describe("a large dSYM upload, read while the pod serves other requests", () => {
  test("is read in its own thread: the request thread is never held up long, as it was for all of the reading", () => {
    expect({
      measured: measurement !== null,
      // The child's own output, shown only when it measured nothing.
      output: measurement ? "" : childOutput.slice(-4000),
    }).toEqual({ measured: true, output: "" });

    expect(measurement!.nextCalledWith).toBeNull();
    expect(measurement!.responses).toBe(1);
    expect([...measurement!.dsyms].sort()).toEqual([
      `CartKit ${FRAMEWORK_FUNCTIONS}`,
      `MyApp ${APP_FUNCTIONS}`,
    ]);

    // Milliseconds of this thread's CPU at a stretch: the reading, all at once.
    expect(measurement!.whileReadHere).toBeGreaterThan(150);
    // Handing the upload over and storing what comes back, a little at a time.
    expect(measurement!.whileUploaded).toBeLessThan(100);
  });
});
