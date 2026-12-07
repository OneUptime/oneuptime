import {
  SUPPORT_CONFIG_ALLOW_LIST,
  getRedactedConfig,
  getRuntimeInfo,
} from "../../API/AdminHealth";
import ProcessFaults from "Common/Server/Utils/ProcessFaults";
import { JSONObject } from "Common/Types/JSON";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import logger from "Common/Server/Utils/Logger";

/*
 * #12922: an uncaught exception ends the process now, and a promise
 * rejection nothing handled is counted. The support bundle's runtime section
 * says how many this process kept running after, and when the last came -
 * counts and times, never a message, which may carry customer data - and
 * its config says whether an operator turned either exit on or off.
 */

const KEYS: Array<string> = [
  "EXIT_ON_UNCAUGHT_EXCEPTION",
  "EXIT_ON_UNHANDLED_REJECTION",
];

const saved: Record<string, string | undefined> = {};

describe("support bundle: uncaught exceptions and unhandled rejections", () => {
  beforeEach(() => {
    for (const key of KEYS) {
      saved[key] = process.env[key];
      delete process.env[key];
    }

    jest.spyOn(logger, "error").mockImplementation((): void => {
      return undefined;
    });
    ProcessFaults.reset();
  });

  afterEach(() => {
    for (const key of KEYS) {
      if (saved[key] === undefined) {
        delete process.env[key];
      } else {
        process.env[key] = saved[key];
      }
    }

    ProcessFaults.reset();
    jest.restoreAllMocks();
  });

  test("the runtime section counts the rejections nothing handled, with no message", () => {
    expect(getRuntimeInfo()["processFaults"]).toEqual({
      uncaughtExceptionsKeptRunning: 0,
      lastUncaughtExceptionAt: null,
      unhandledRejections: 0,
      lastUnhandledRejectionAt: null,
    });

    ProcessFaults.onUnhandledRejection(
      new Error("customer@example.com was not found"),
      {},
    );

    const faults: JSONObject = getRuntimeInfo()["processFaults"] as JSONObject;

    expect(faults["unhandledRejections"]).toBe(1);
    expect(typeof faults["lastUnhandledRejectionAt"]).toBe("string");
    expect(JSON.stringify(faults)).not.toContain("customer@example.com");
  });

  test("both switches are allow-listed, and an operator's value reaches the bundle", () => {
    for (const key of KEYS) {
      expect(SUPPORT_CONFIG_ALLOW_LIST).toContain(key);
    }

    process.env["EXIT_ON_UNCAUGHT_EXCEPTION"] = "false";

    const config: JSONObject = getRedactedConfig();

    expect(config["EXIT_ON_UNCAUGHT_EXCEPTION"]).toBe("false");
    expect("EXIT_ON_UNHANDLED_REJECTION" in config).toBe(false);
  });
});
