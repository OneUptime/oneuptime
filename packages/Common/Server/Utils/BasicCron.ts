import logger from "./Logger";
import { PromiseVoidFunction } from "../../Types/FunctionTypes";
import Sleep from "../../Types/Sleep";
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

  cron.schedule(options.schedule, async () => {
    try {
      if (jitterMs > 0) {
        await Sleep.sleep(jitterMs);
      }
      logger.debug(`Job ${jobName} Start`);
      await runFunction();
      logger.debug(`Job ${jobName} End`);
    } catch (e) {
      logger.debug(`Job ${jobName} Error`);
      logger.error(e);
    }
  });

  if (options.runOnStartup) {
    if (jitterMs > 0) {
      await Sleep.sleep(jitterMs);
    }
    logger.debug(`Job ${jobName} - Start on Startup`);
    await runFunction();
  }
};

export default BasicCron;
