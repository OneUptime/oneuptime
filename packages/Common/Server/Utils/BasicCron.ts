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

  const runGuardedTick: (isStartup: boolean) => Promise<void> = async (
    isStartup: boolean,
  ): Promise<void> => {
    if (isRunning) {
      logger.warn(
        `Job ${jobName} is still running from a previous tick. Skipping overlapping run.`,
        { jobName },
      );
      return;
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
  };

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
