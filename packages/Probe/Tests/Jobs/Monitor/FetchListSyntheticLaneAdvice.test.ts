// Set required env vars before importing modules that pull in Config.ts.
process.env["ONEUPTIME_URL"] = "https://oneuptime.example.com";
process.env["PROBE_KEY"] = "test-probe-key";
process.env["PROBE_ID"] = "11111111-2222-3333-4444-555555555555";

import { describe, expect, jest, test } from "@jest/globals";

/*
 * What a probe whose synthetic lane is full says to do (#12515).
 *
 * Since #12132 a probe with a memory limit runs as many synthetic checks at
 * once as fit it. Raising PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY there gives
 * each check less memory, and most fail at it - yet both lane-full warnings
 * said to raise it. Now a probe with a limit says to give it more memory, or
 * to scale its replicas, and one without says what it always did.
 *
 * Each case loads the probe afresh, with the memory limit it reads at start
 * (MemoryUtil.getContainerMemoryLimitInBytes) as given, as a container
 * would have it, and calls both warnings.
 */

const MIB: number = 1024 * 1024;

const NO_LIMIT_ADVICE: string =
  "Scale probe replicas or raise PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY / PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE.";

interface FetchListModule {
  FetchListAndProbe: unknown;
  resetProbeWorkerRunState: () => void;
}

interface Warnings {
  backpressure: string;
  laneFull: string;
}

// Both lane-full warnings of a probe whose memory limit is `limit`.
function warningsOfProbeWith(limit: number | null): Warnings {
  const warnings: Array<string> = [];

  jest.isolateModules(() => {
    /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
    const memory: { getContainerMemoryLimitInBytes: () => number | null } =
      require("Common/Server/Utils/Memory").default;
    const logger: { warn: (message: unknown) => void } =
      require("Common/Server/Utils/Logger").default;

    jest.spyOn(memory, "getContainerMemoryLimitInBytes").mockReturnValue(limit);
    jest.spyOn(logger, "warn").mockImplementation((message: unknown) => {
      warnings.push(String(message));
    });

    const fetchList: FetchListModule = require("../../../Jobs/Monitor/FetchList");
    /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
    const probe: {
      noteSyntheticBackpressure: (reason: string) => void;
      warnSyntheticLaneFull: () => void;
    } = fetchList.FetchListAndProbe as {
      noteSyntheticBackpressure: (reason: string) => void;
      warnSyntheticLaneFull: () => void;
    };

    probe.noteSyntheticBackpressure("waiter_queue_full");
    // The two share one warning a minute; start the minute again.
    fetchList.resetProbeWorkerRunState();
    probe.warnSyntheticLaneFull();
  });

  jest.restoreAllMocks();

  const lane: Array<string> = warnings.filter((warning: string): boolean => {
    return warning.startsWith("Synthetic monitor queue is full");
  });

  expect(lane).toHaveLength(2);

  return { backpressure: lane[0]!, laneFull: lane[1]! };
}

describe("a probe whose synthetic lane is full", () => {
  test("with a memory limit, both warnings say to give it more memory or scale its replicas, and do not name the concurrency setting", () => {
    const warnings: Warnings = warningsOfProbeWith(1536 * MIB);

    for (const warning of [warnings.backpressure, warnings.laneFull]) {
      expect(warning).toContain(
        "Give the probe more memory than its limit of 1.5 GiB, or scale probe replicas",
      );
      expect(warning).not.toContain("PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY");
      expect(warning).not.toContain(NO_LIMIT_ADVICE);
    }
    expect(warnings.backpressure).toContain("applying backpressure");
    expect(warnings.laneFull).toContain("wait at the server until it has room");
  });

  test("on a smaller limit, names that limit", () => {
    expect(warningsOfProbeWith(768 * MIB).laneFull).toContain(
      "more memory than its limit of 768 MiB",
    );
  });

  test("without a memory limit, both warnings read as they always did", () => {
    const warnings: Warnings = warningsOfProbeWith(null);

    for (const warning of [warnings.backpressure, warnings.laneFull]) {
      expect(warning.endsWith(` ${NO_LIMIT_ADVICE}`)).toBe(true);
      expect(warning).not.toContain("more memory");
    }
  });
});
