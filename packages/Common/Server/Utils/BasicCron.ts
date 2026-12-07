import logger from "./Logger";
import { PromiseVoidFunction } from "../../Types/FunctionTypes";
import Sleep from "../../Types/Sleep";
import Telemetry, { Span, SpanStatusCode } from "./Telemetry";
import AppMetrics from "./Telemetry/AppMetrics";
import TelemetryContext from "./Telemetry/TelemetryContext";
import {
  COMPONENT_ATTRIBUTE_KEY,
  TelemetryComponent,
  UNIT_OF_WORK_ATTRIBUTE_KEY,
  UnitOfWork,
} from "../../Types/Telemetry/UnitOfWork";
import cron from "node-cron";

type BasicCronProps = {
  jobName: string;
  options: {
    schedule: string;
    runOnStartup: boolean;
    /*
     * Optional deterministic per-process jitter in milliseconds (#11745) to
     * spread fleet-wide cron ticks uniformly across the schedule window instead
     * of firing simultaneously at :00.
     */
    jitterMs?: number | undefined;
  };
  runFunction: PromiseVoidFunction;
};

type BasicCronFunction = (props: BasicCronProps) => void;

/*
 * Each job's guarded tick, by its name: what runBasicCronJobNow runs.
 * Resolves true when the tick ran, false when one was running already - and
 * the job then runs once more when that tick ends.
 */
const guardedTicksByJobName: Map<string, () => Promise<boolean>> = new Map();

/*
 * Runs a job's tick now, outside its schedule: a probe's job woken when
 * work is created for it (OneUptime issue #12300). Held to the job's own
 * rule - never two ticks of it at once - and with no jitter, since what
 * woke it is spread across the fleet already. A job woken while a tick of
 * it runs runs once more when that tick ends: the tick may have looked for
 * work before what woke it was made. Resolves true once it has run, false
 * when there is no such job or a tick of it was running. Never rejects.
 */
export async function runBasicCronJobNow(jobName: string): Promise<boolean> {
  const runTick: (() => Promise<boolean>) | undefined =
    guardedTicksByJobName.get(jobName);

  if (!runTick) {
    return false;
  }

  try {
    return await runTick();
  } catch (e) {
    logger.error(`Job ${jobName} failed when run out of schedule`, {
      jobName,
    });
    logger.error(e, { jobName });
    return false;
  }
}

async function runInstrumentedCronTick(data: {
  jobName: string;
  runFunction: PromiseVoidFunction;
  isStartup: boolean;
}): Promise<void> {
  const { jobName, runFunction, isStartup } = data;
  const startNs: bigint = process.hrtime.bigint();
  let outcome: "success" | "error" = "success";

  try {
    await TelemetryContext.runWithIsolatedContext(
      {
        jobName,
        [UNIT_OF_WORK_ATTRIBUTE_KEY]: UnitOfWork.WorkerJob,
        [COMPONENT_ATTRIBUTE_KEY]: TelemetryComponent.Worker,
      },
      () => {
        return Telemetry.startActiveSpan<Promise<void>>({
          name: `cron ${jobName}`,
          options: {
            root: true,
            attributes: {
              "cron.job": jobName,
              "cron.runner": "node_cron",
              "cron.startup": isStartup,
            },
          },
          fn: async (span: Span): Promise<void> => {
            try {
              logger.debug(
                isStartup
                  ? `Job ${jobName} - Start on Startup`
                  : `Job ${jobName} Start`,
              );
              await runFunction();
              logger.debug(`Job ${jobName} End`);
              span.setStatus({ code: SpanStatusCode.OK });
            } catch (e) {
              outcome = "error";
              Telemetry.recordExceptionOnSpan({ span, exception: e });
              logger.error(`Job ${jobName} failed`, { jobName });
              logger.error(e, { jobName });
            } finally {
              Telemetry.endSpan(span);
            }
          },
        });
      },
    );
  } finally {
    try {
      if (
        typeof Telemetry.isMetricsEnabled === "function" &&
        Telemetry.isMetricsEnabled()
      ) {
        const durationMs: number =
          Number(process.hrtime.bigint() - startNs) / 1e6;
        const attrs: Record<string, string> = {
          "cron.job": jobName,
          "cron.runner": "node_cron",
          outcome,
        };
        if (typeof AppMetrics.getCronRunCounter === "function") {
          AppMetrics.getCronRunCounter().add(1, attrs);
        }
        if (typeof AppMetrics.getCronRunDuration === "function") {
          AppMetrics.getCronRunDuration().record(durationMs, attrs);
        }
      }
    } catch {
      // Metrics must never break cron ticks.
    }
  }
}

const BasicCron: BasicCronFunction = async (
  props: BasicCronProps,
): Promise<void> => {
  const { jobName, options, runFunction } = props;
  const jitterMs: number =
    typeof options.jitterMs === "number" &&
    Number.isFinite(options.jitterMs) &&
    options.jitterMs > 0
      ? Math.floor(options.jitterMs)
      : 0;

  let isRunning: boolean = false;
  /*
   * Woken while a tick ran (#12300): the job runs once more when the tick
   * ends - once, however often it was woken meanwhile.
   */
  let isRunAgainRequested: boolean = false;

  const runGuardedTick: (
    isStartup: boolean,
    isOutOfSchedule?: boolean,
  ) => Promise<boolean> = async (
    isStartup: boolean,
    isOutOfSchedule: boolean = false,
  ): Promise<boolean> => {
    if (isRunning) {
      if (isOutOfSchedule) {
        isRunAgainRequested = true;
        logger.debug(
          `Job ${jobName} is running. It runs once more when it ends.`,
          { jobName },
        );
        return false;
      }

      logger.warn(
        `Job ${jobName} is still running from a previous tick. Skipping overlapping run.`,
        { jobName },
      );
      return false;
    }

    isRunning = true;
    try {
      await runInstrumentedCronTick({
        jobName,
        runFunction,
        isStartup,
      });
    } finally {
      isRunning = false;
    }

    if (isRunAgainRequested) {
      isRunAgainRequested = false;
      await runGuardedTick(false, true);
    }

    return true;
  };

  guardedTicksByJobName.set(jobName, (): Promise<boolean> => {
    return runGuardedTick(false, true);
  });

  cron.schedule(options.schedule, async () => {
    if (jitterMs > 0) {
      await Sleep.sleep(jitterMs);
    }
    await runGuardedTick(false);
  });

  if (options.runOnStartup) {
    try {
      if (jitterMs > 0) {
        await Sleep.sleep(jitterMs);
      }
      await runGuardedTick(true);
    } catch (e) {
      logger.error(`Job ${jobName} failed on startup`, { jobName });
      logger.error(e, { jobName });
    }
  }
};

export default BasicCron;
