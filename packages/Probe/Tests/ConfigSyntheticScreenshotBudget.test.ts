import { MAX_SYNTHETIC_MONITOR_SCREENSHOT_BYTES_PER_CHECK } from "../Utils/Monitors/SyntheticRuntime/Limits";

/*
 * PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK (#12310): the
 * screenshot bytes one synthetic check keeps over all its browsers and
 * screen sizes. 8 MiB unless set; 0 keeps none; a value the probe cannot
 * read, or above 24 MiB, is ignored and 8 MiB is used, as the probe's other
 * number settings are.
 */
describe("a synthetic check's screenshot budget", () => {
  const VARIABLE: string =
    "PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK";
  const MIB: number = 1024 * 1024;
  const originalOneUptimeUrl: string | undefined = process.env["ONEUPTIME_URL"];
  const originalProbeKey: string | undefined = process.env["PROBE_KEY"];
  const originalBudget: string | undefined = process.env[VARIABLE];

  beforeAll(() => {
    process.env["ONEUPTIME_URL"] = "http://oneuptime.test";
    process.env["PROBE_KEY"] = "test-probe-key";
  });

  afterAll(() => {
    restoreEnvironment("ONEUPTIME_URL", originalOneUptimeUrl);
    restoreEnvironment("PROBE_KEY", originalProbeKey);
    restoreEnvironment(VARIABLE, originalBudget);
  });

  test("is 8 MiB when the probe sets none", () => {
    expect(loadBudget(undefined)).toBe(8 * MIB);
    expect(loadBudget("")).toBe(8 * MIB);
  });

  test.each([
    ["none at all", "0", 0],
    ["1 MiB", String(MIB), MIB],
    ["the most a probe may keep", String(24 * MIB), 24 * MIB],
  ])("takes %s", (_name: string, configured: string, expected: number) => {
    expect(loadBudget(configured)).toBe(expected);
  });

  test.each([
    ["above 24 MiB", String(24 * MIB + 1)],
    ["below zero", "-1"],
    ["not a number", "eight megabytes"],
  ])(
    "ignores a value %s, and keeps 8 MiB",
    (_name: string, configured: string) => {
      expect(loadBudget(configured)).toBe(8 * MIB);
    },
  );

  test("tops out where the check's result, base64-encoded with its runs' logs, still fits the 50 MiB OneUptime takes from a probe", () => {
    expect(MAX_SYNTHETIC_MONITOR_SCREENSHOT_BYTES_PER_CHECK).toBe(24 * MIB);
    // Six runs (two browsers, three screen sizes), each with a full log.
    const sixFullLogs: number = 6 * 1_000_000;
    expect(
      Math.ceil(MAX_SYNTHETIC_MONITOR_SCREENSHOT_BYTES_PER_CHECK / 3) * 4 +
        sixFullLogs,
    ).toBeLessThan(50 * MIB - 10 * MIB);
  });

  function loadBudget(value: string | undefined): number {
    restoreEnvironment(VARIABLE, value);
    let budget: number = -1;

    jest.isolateModules(() => {
      /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
      const config: {
        PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK: number;
      } = require("../Config") as {
        PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK: number;
      };
      /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
      budget = config.PROBE_SYNTHETIC_MONITOR_MAX_SCREENSHOT_BYTES_PER_CHECK;
    });

    return budget;
  }

  function restoreEnvironment(key: string, value: string | undefined): void {
    if (value === undefined) {
      delete process.env[key];
    } else {
      process.env[key] = value;
    }
  }
});
