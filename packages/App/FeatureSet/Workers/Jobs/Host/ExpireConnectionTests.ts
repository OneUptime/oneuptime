import { EVERY_MINUTE } from "Common/Utils/CronTime";
import RunCron from "../../Utils/Cron";
import logger from "Common/Server/Utils/Logger";
import HostConnectionTestService from "Common/Server/Services/HostConnectionTestService";

/*
 * Expires agentless host connection tests that no probe picked up or completed
 * within their timeout window, wiping any inline secrets still on the row.
 */

const JOB_NAME: string = "Host:ExpireConnectionTests";

RunCron(
  JOB_NAME,
  { schedule: EVERY_MINUTE, runOnStartup: false },
  async (): Promise<void> => {
    try {
      await HostConnectionTestService.expireStaleTests();
    } catch (err) {
      logger.error(
        `${JOB_NAME} cron failed: ${err instanceof Error ? err.message : String(err)}`,
      );
      throw err;
    }
  },
);
