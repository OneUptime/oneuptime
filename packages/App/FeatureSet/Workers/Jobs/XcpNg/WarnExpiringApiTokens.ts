import { EVERY_HOUR } from "Common/Utils/CronTime";
import RunCron from "../../Utils/Cron";
import logger from "Common/Server/Utils/Logger";
import XcpNgApiTokenExpiry from "Common/Server/Utils/XcpNg/XcpNgApiTokenExpiry";

/*
 * ------------------------------------------------------------------
 * XcpNg:WarnExpiringApiTokens
 *
 * Every hour, tell of the Xen Orchestra API tokens that expire soon, at two
 * steps - two weeks before (XCP_NG_API_TOKEN_WARNING_DAYS) and on the last
 * day - each once (XcpNgApiTokenExpiry): on the feed of every pool read
 * through the connection, and to the owners of those pools by email, and
 * by SMS, a call or push as their notification settings have it, with a
 * link that opens Edit Connection (#11316). Hourly, so a token whose expiry
 * the probe reads for the first time already inside a step is told of the
 * same hour, and a new token stops it at once.
 * ------------------------------------------------------------------
 */

const JOB_NAME: string = "XcpNg:WarnExpiringApiTokens";

RunCron(
  JOB_NAME,
  { schedule: EVERY_HOUR, runOnStartup: false },
  async (): Promise<void> => {
    try {
      await XcpNgApiTokenExpiry.warnExpiringTokens();
    } catch (err) {
      logger.error(
        `${JOB_NAME} cron failed: ${err instanceof Error ? err.message : String(err)}`,
      );
      throw err;
    }
  },
);
