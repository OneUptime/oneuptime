import type { ProbeIngestJobData } from "../Services/Queue/TelemetryQueueService";
import TelemetryBodyStore from "./TelemetryBodyStore";
import logger from "Common/Server/Utils/Logger";
import BadDataException from "Common/Types/Exception/BadDataException";
import { JSONObject, JSONValue } from "Common/Types/JSON";
import { SCREENSHOTS_OMITTED_FIELD } from "Common/Utils/Monitor/StateChangeLogScreenshots";

/*
 * A PROBE CHECK'S SCREENSHOTS WAIT OUTSIDE ITS QUEUED JOB (OneUptime issue
 * #12681).
 *
 * A Synthetic monitor's check carries the screenshots its script took, in
 * every browser and at every screen size it ran: base64 text in the check,
 * up to 8 MiB of images a check (#12310) and a third more as text. The
 * ingest API queued that text in the check's MonitorIngest job, and BullMQ
 * keeps a job's data in Valkey while the job waits, and after it is done:
 * MonitorIngest keeps the data of its 50 latest completed jobs and 50 latest
 * failed ones (Queue.getFinishedJobRetention), which nothing reads.
 *
 * So the ingest API takes the screenshots out of the check and stores them
 * in the job-body store OTel ingest uses (TelemetryBodyStore), as the image
 * bytes they are: one body a job, under the job's bodyKey. The job says
 * where each screenshot was and how many bytes it is
 * (StagedScreenshotsOfJob). The worker puts them back before anything reads
 * the check, so the monitor's logs, its probes' latest checks, incidents and
 * alerts and their templates, and a Test Monitor's result get the check as
 * the probe sent it.
 *
 * The body is deleted once its job succeeds or fails for good
 * (ProcessTelemetry). One nothing deletes - its job handed back until it
 * failed, or its API server stopped between storing it and queueing the job
 * - expires with its time to live (TelemetryBodyStore, six hours unless
 * TELEMETRY_BODY_TTL_SECONDS says otherwise).
 *
 * Neither the probe nor what it sends changes, so every probe release is
 * read as before. While servers run different releases:
 *   - a job a release before this one queued carries its screenshots in its
 *     data, and is processed as it always was;
 *   - a job this release queues is of a kind of its own
 *     (STAGED_SCREENSHOTS_JOB_TYPE). A worker of a release before this one
 *     does not know it, so it hands the job back to the queue for a worker
 *     of this one (describeUnknownTelemetryJob, UnknownQueueJob, #5546),
 *     for up to half an hour, rather than reading the check without its
 *     screenshots. The body outlives that.
 *
 * Only text that is base64 as Node writes it is taken out: decoded and
 * written again, it is the same text, so putting it back is exact. A run
 * with any other screenshot keeps all of its screenshots in the job, and so
 * does a check whose screenshots could not be stored.
 */

// Where a check keeps a Synthetic monitor's runs, and a run its screenshots.
const RUNS_FIELD: string = "syntheticMonitorResponse";
const SCREENSHOTS_FIELD: string = "screenshots";

// The kind of a probe ingest job whose checks' screenshots wait in its body.
export type StagedScreenshotsJobType = "screenshots-staged";

export const STAGED_SCREENSHOTS_JOB_TYPE: StagedScreenshotsJobType =
  "screenshots-staged";

// The kinds of probe ingest job whose checks can carry screenshots.
export type StageableProbeIngestJobType =
  | "probe-response"
  | "probe-response-batch"
  | "monitor-test";

const STAGEABLE_JOB_TYPES: Record<StageableProbeIngestJobType, true> = {
  "probe-response": true,
  "probe-response-batch": true,
  "monitor-test": true,
};

export function isStageableProbeIngestJobType(
  jobType: unknown,
): jobType is StageableProbeIngestJobType {
  return (
    typeof jobType === "string" &&
    Object.prototype.hasOwnProperty.call(STAGEABLE_JOB_TYPES, jobType)
  );
}

// A screenshot in the body: its name, and how many bytes of the body it is.
export interface StagedScreenshot {
  name: string;
  bytes: number;
}

// A run whose screenshots are in the body, in the order they follow there.
export interface StagedScreenshotsOfRun {
  // The check the run is of: its place among the job's checks.
  check: number;
  // The run: its place in the check's syntheticMonitorResponse.
  run: number;
  screenshots: Array<StagedScreenshot>;
}

// What a job whose screenshots wait in its body says of them.
export interface StagedScreenshotsOfJob {
  // The kind of job it is once its screenshots are back.
  jobType: StageableProbeIngestJobType;
  // The runs whose screenshots are in the body, in the body's order.
  runs: Array<StagedScreenshotsOfRun>;
}

export interface ScreenshotsTakenOut {
  // The checks without the screenshots taken out: copies where they changed.
  checks: Array<JSONObject | undefined>;
  runs: Array<StagedScreenshotsOfRun>;
  // The screenshots' bytes, one after another.
  body: Buffer;
}

export interface ScreenshotsPutBack {
  // The checks with their screenshots: copies where they changed.
  checks: Array<JSONObject | undefined>;
  /*
   * False when the body was gone, or did not hold what the job says it
   * does: then no screenshot is put back, and each run says it left its
   * screenshots out (areScreenshotsOmitted).
   */
  isComplete: boolean;
}

// A job whose screenshots were taken out, and the key of their body.
export interface StagedProbeIngestJob {
  probeIngest: ProbeIngestJobData;
  bodyKey: string;
}

function isPlainObject(value: unknown): value is JSONObject {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function isCount(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

// The run at a place in the checks, when there is one.
function runAt(
  checks: Array<JSONObject | undefined>,
  checkIndex: unknown,
  runIndex: unknown,
): JSONObject | null {
  if (!isCount(checkIndex) || !isCount(runIndex)) {
    return null;
  }

  const check: JSONObject | undefined = checks[checkIndex];
  const runs: JSONValue | undefined = isPlainObject(check)
    ? check[RUNS_FIELD]
    : undefined;

  if (!Array.isArray(runs)) {
    return null;
  }

  const run: JSONValue | undefined = runs[runIndex];

  return isPlainObject(run) ? run : null;
}

/*
 * Copies the checks on the way to the runs about to change, and nothing
 * else: a check's other fields, its other runs and a run's other fields
 * are the same objects. Returns the copied checks, and a function that
 * gives the copy of a run to change.
 */
function copyOnTheWayTo(checks: Array<JSONObject | undefined>): {
  checks: Array<JSONObject | undefined>;
  runToChange: (checkIndex: number, runIndex: number) => JSONObject;
} {
  const copiedChecks: Array<JSONObject | undefined> = checks.slice();
  const copiedRuns: Map<number, Array<JSONValue>> = new Map<
    number,
    Array<JSONValue>
  >();
  const copiedRunObjects: Set<JSONObject> = new Set<JSONObject>();

  const runToChange: (checkIndex: number, runIndex: number) => JSONObject = (
    checkIndex: number,
    runIndex: number,
  ): JSONObject => {
    let runs: Array<JSONValue> | undefined = copiedRuns.get(checkIndex);

    if (!runs) {
      const check: JSONObject = checks[checkIndex] as JSONObject;
      runs = (check[RUNS_FIELD] as Array<JSONValue>).slice();
      copiedRuns.set(checkIndex, runs);
      copiedChecks[checkIndex] = { ...check, [RUNS_FIELD]: runs };
    }

    const run: JSONObject = runs[runIndex] as JSONObject;

    if (copiedRunObjects.has(run)) {
      return run;
    }

    const copy: JSONObject = { ...run };
    copiedRunObjects.add(copy);
    runs[runIndex] = copy;

    return copy;
  };

  return { checks: copiedChecks, runToChange: runToChange };
}

export default class ProbeIngestScreenshots {
  /*
   * The checks without their screenshots, and the screenshots as bytes: null
   * when none can be taken out. The checks given are not changed.
   */
  public static takeOut(
    checks: Array<JSONObject | undefined>,
  ): ScreenshotsTakenOut | null {
    interface FoundRun {
      check: number;
      run: number;
      names: Array<string>;
      texts: Array<string>;
    }

    const found: Array<FoundRun> = [];
    let mostBytes: number = 0;

    checks.forEach((check: JSONObject | undefined, checkIndex: number) => {
      const runs: JSONValue | undefined = isPlainObject(check)
        ? check[RUNS_FIELD]
        : undefined;

      if (!Array.isArray(runs)) {
        return;
      }

      runs.forEach((run: JSONValue, runIndex: number) => {
        const screenshots: JSONValue | undefined = isPlainObject(run)
          ? run[SCREENSHOTS_FIELD]
          : undefined;

        if (!isPlainObject(screenshots)) {
          return;
        }

        const names: Array<string> = Object.keys(screenshots);
        const texts: Array<string> = [];

        for (const name of names) {
          const text: JSONValue | undefined = screenshots[name];

          // A run with a screenshot that is not text keeps all of them.
          if (typeof text !== "string") {
            return;
          }

          texts.push(text);
        }

        if (texts.length === 0) {
          return;
        }

        found.push({
          check: checkIndex,
          run: runIndex,
          names: names,
          texts: texts,
        });

        for (const text of texts) {
          // At least what the text decodes to: exact for base64 as Node writes it.
          mostBytes += Buffer.byteLength(text, "base64");
        }
      });
    });

    if (found.length === 0) {
      return null;
    }

    const body: Buffer = Buffer.allocUnsafe(mostBytes);
    const runs: Array<StagedScreenshotsOfRun> = [];
    let offset: number = 0;

    for (const run of found) {
      const startOfRun: number = offset;
      const screenshots: Array<StagedScreenshot> = [];

      for (let index: number = 0; index < run.texts.length; index++) {
        const text: string = run.texts[index]!;
        const bytes: number = body.write(
          text,
          offset,
          body.length - offset,
          "base64",
        );

        // Text Node would write otherwise cannot be put back as it came.
        if (body.toString("base64", offset, offset + bytes) !== text) {
          break;
        }

        screenshots.push({ name: run.names[index]!, bytes: bytes });
        offset += bytes;
      }

      if (screenshots.length !== run.texts.length) {
        // The run keeps all of its screenshots in the job.
        offset = startOfRun;
        continue;
      }

      runs.push({ check: run.check, run: run.run, screenshots: screenshots });
    }

    // Nothing to keep out of the job: no run taken out, or not one byte.
    if (runs.length === 0 || offset === 0) {
      return null;
    }

    const copied: {
      checks: Array<JSONObject | undefined>;
      runToChange: (checkIndex: number, runIndex: number) => JSONObject;
    } = copyOnTheWayTo(checks);

    for (const run of runs) {
      delete copied.runToChange(run.check, run.run)[SCREENSHOTS_FIELD];
    }

    return {
      checks: copied.checks,
      runs: runs,
      body: offset === body.length ? body : body.subarray(0, offset),
    };
  }

  /*
   * The checks with the screenshots in the body put back where they were
   * taken from, in their order. When the body is gone, or does not hold
   * what the runs say it does, none is put back and each run says it left
   * its screenshots out. The checks given are not changed.
   */
  public static putBack(data: {
    checks: Array<JSONObject | undefined>;
    runs: Array<StagedScreenshotsOfRun>;
    body: Buffer | null;
  }): ScreenshotsPutBack {
    let bytesSaid: number = 0;
    let isComplete: boolean = data.body !== null && Array.isArray(data.runs);

    const runs: Array<StagedScreenshotsOfRun> = Array.isArray(data.runs)
      ? data.runs
      : [];

    for (const run of runs) {
      const isWhole: boolean =
        isPlainObject(run) &&
        runAt(data.checks, run.check, run.run) !== null &&
        Array.isArray(run.screenshots) &&
        run.screenshots.every((screenshot: StagedScreenshot) => {
          return (
            isPlainObject(screenshot) &&
            typeof screenshot.name === "string" &&
            isCount(screenshot.bytes)
          );
        });

      if (!isWhole) {
        isComplete = false;
        continue;
      }

      for (const screenshot of run.screenshots) {
        bytesSaid += screenshot.bytes;
      }
    }

    if (data.body && data.body.length !== bytesSaid) {
      isComplete = false;
    }

    const copied: {
      checks: Array<JSONObject | undefined>;
      runToChange: (checkIndex: number, runIndex: number) => JSONObject;
    } = copyOnTheWayTo(data.checks);

    let offset: number = 0;

    for (const run of runs) {
      if (!isPlainObject(run) || !runAt(data.checks, run.check, run.run)) {
        continue;
      }

      const target: JSONObject = copied.runToChange(run.check, run.run);

      if (!isComplete || !data.body) {
        target[SCREENSHOTS_OMITTED_FIELD] = true;
        continue;
      }

      const screenshots: JSONObject = {};

      for (const screenshot of run.screenshots) {
        /*
         * Defined, not assigned: a name the script chose may be any text,
         * "__proto__" too, and is put back as a screenshot of that name.
         */
        Object.defineProperty(screenshots, screenshot.name, {
          value: data.body.toString(
            "base64",
            offset,
            offset + screenshot.bytes,
          ),
          enumerable: true,
          writable: true,
          configurable: true,
        });
        offset += screenshot.bytes;
      }

      target[SCREENSHOTS_FIELD] = screenshots;
    }

    return { checks: copied.checks, isComplete: isComplete };
  }

  /*
   * The job to queue for a probe's checks with their screenshots taken out,
   * and the key they were stored under: null when there are none to take
   * out, or they could not be stored - then the job carries them, as it
   * did before.
   */
  public static async stageJob(
    job: ProbeIngestJobData,
  ): Promise<StagedProbeIngestJob | null> {
    if (!isStageableProbeIngestJobType(job.jobType)) {
      return null;
    }

    const takenOut: ScreenshotsTakenOut | null = this.takeOut(
      this.getChecks(job, job.jobType),
    );

    if (!takenOut) {
      return null;
    }

    let bodyKey: string;

    try {
      bodyKey = await TelemetryBodyStore.storeBody(takenOut.body);
    } catch (err) {
      logger.warn(
        "ProbeIngestScreenshots: a probe check's screenshots could not be stored in Valkey on their own, so its queued job carries them.",
      );
      logger.warn(err);
      return null;
    }

    return {
      bodyKey: bodyKey,
      probeIngest: {
        ...job,
        ...this.withChecks(job, job.jobType, takenOut.checks),
        jobType: STAGED_SCREENSHOTS_JOB_TYPE,
        stagedScreenshots: { jobType: job.jobType, runs: takenOut.runs },
      },
    };
  }

  /*
   * The job as it was queued before its checks' screenshots were taken out:
   * its own kind, the screenshots back in its checks. A job of any other
   * kind comes back as it was given. Fails the attempt when Valkey cannot
   * be reached (TelemetryBodyStore.readBody), so a retry reads the body.
   */
  public static async putBackInJob(data: {
    probeIngest: ProbeIngestJobData;
    bodyKey?: string | undefined;
  }): Promise<ProbeIngestJobData> {
    const job: ProbeIngestJobData = data.probeIngest;

    if (job.jobType !== STAGED_SCREENSHOTS_JOB_TYPE) {
      return job;
    }

    const staged: StagedScreenshotsOfJob | undefined = job.stagedScreenshots;

    if (!staged || !isStageableProbeIngestJobType(staged.jobType)) {
      throw new BadDataException(
        "A queued probe ingest job whose screenshots were stored on their own does not say what kind of job it is without them, so its checks cannot be read.",
      );
    }

    const body: Buffer | null = data.bodyKey
      ? await TelemetryBodyStore.readBody(data.bodyKey)
      : null;

    const putBack: ScreenshotsPutBack = this.putBack({
      checks: this.getChecks(job, staged.jobType),
      runs: staged.runs,
      body: body,
    });

    if (!putBack.isComplete) {
      logger.warn(
        `ProbeIngestScreenshots: the screenshots stored for a queued probe check (${data.bodyKey || "no key"}) were gone, or not what its job says, when its worker came to it. Its checks are read without them, and each run says it left its screenshots out.`,
      );
    }

    const restored: ProbeIngestJobData = {
      ...job,
      ...this.withChecks(job, staged.jobType, putBack.checks),
      jobType: staged.jobType,
    };

    delete restored.stagedScreenshots;

    return restored;
  }

  // The checks of a job of a kind that carries them, in order.
  private static getChecks(
    job: ProbeIngestJobData,
    jobType: StageableProbeIngestJobType,
  ): Array<JSONObject | undefined> {
    if (jobType === "probe-response-batch") {
      const checks: unknown = job.probeMonitorResponses?.probeMonitorResponses;

      return Array.isArray(checks) ? (checks as Array<JSONObject>) : [];
    }

    const check: JSONValue | undefined =
      job.probeMonitorResponse?.["probeMonitorResponse"];

    return [isPlainObject(check) ? check : undefined];
  }

  // The parts of a job that hold its checks, holding these.
  private static withChecks(
    job: ProbeIngestJobData,
    jobType: StageableProbeIngestJobType,
    checks: Array<JSONObject | undefined>,
  ): Partial<ProbeIngestJobData> {
    if (jobType === "probe-response-batch") {
      if (!job.probeMonitorResponses) {
        return {};
      }

      return {
        probeMonitorResponses: {
          ...job.probeMonitorResponses,
          probeMonitorResponses: checks as Array<JSONObject>,
        },
      };
    }

    if (!job.probeMonitorResponse || checks[0] === undefined) {
      return {};
    }

    return {
      probeMonitorResponse: {
        ...job.probeMonitorResponse,
        probeMonitorResponse: checks[0],
      },
    };
  }
}
