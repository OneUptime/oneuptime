import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import MonitorType, {
  MonitorTypeHelper,
} from "Common/Types/Monitor/MonitorType";

/*
 * The key in a heartbeat URL is its credential: whoever has it can report
 * for the monitor. An Incoming Request monitor and a Cron Job monitor are
 * sent to the same /heartbeat/<key> URL, with the monitor's
 * incomingRequestSecretKey, so the monitor's Settings page offers to reset
 * that key for both - the Cron Job docs send people there when a URL leaks.
 */

const SETTINGS_PAGE: string = fs.readFileSync(
  path.join(
    __dirname,
    "../../FeatureSet/Dashboard/src/Pages/Monitor/View/Settings.tsx",
  ),
  "utf8",
);

describe("Monitor Settings: resetting a heartbeat URL's key", () => {
  test("the types sent to a heartbeat URL are Incoming Request and Cron Job", () => {
    expect(MonitorTypeHelper.getIncomingRequestKeyMonitorTypes()).toEqual([
      MonitorType.IncomingRequest,
      MonitorType.CronJob,
    ]);
  });

  test("the reset card is shown for every type sent to a heartbeat URL", () => {
    const resetCardAt: number = SETTINGS_PAGE.indexOf(
      'fieldName={"incomingRequestSecretKey"}',
    );
    const guardAt: number = SETTINGS_PAGE.lastIndexOf(
      "MonitorTypeHelper.getIncomingRequestKeyMonitorTypes().includes(",
      resetCardAt,
    );

    expect(resetCardAt).toBeGreaterThan(-1);
    expect(guardAt).toBeGreaterThan(-1);

    // No narrower check on the type between the guard and the card.
    expect(SETTINGS_PAGE.slice(guardAt, resetCardAt)).not.toContain(
      "MonitorType.IncomingRequest",
    );
  });
});
