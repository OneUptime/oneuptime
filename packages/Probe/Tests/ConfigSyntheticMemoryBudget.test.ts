import MemoryUtil from "Common/Server/Utils/Memory";

/*
 * The probe's synthetic settings, as Config hands them to the runtime and to
 * the monitor fetch loop: fitted to the memory limit MemoryUtil reads where
 * they are not set (#12132), and the queue behind them sized from what was
 * fitted.
 */

interface SyntheticConfig {
  PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY: number;
  PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES: number;
  PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE: number;
  PROBE_SYNTHETIC_MONITOR_MEMORY_BUDGET: { note: string | null };
}

const MIB: number = 1024 * 1024;
const SETTINGS: Array<string> = [
  "PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY",
  "PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES",
  "PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE",
  "ONEUPTIME_URL",
  "PROBE_KEY",
];

describe("the synthetic settings the probe runs with", () => {
  const original: Record<string, string | undefined> = Object.fromEntries(
    SETTINGS.map((key: string): [string, string | undefined] => {
      return [key, process.env[key]];
    }),
  );

  beforeEach(() => {
    for (const key of SETTINGS) {
      delete process.env[key];
    }
    process.env["ONEUPTIME_URL"] = "http://oneuptime.test";
    process.env["PROBE_KEY"] = "test-probe-key";
  });

  afterEach(() => {
    jest.restoreAllMocks();
    for (const key of SETTINGS) {
      if (original[key] === undefined) {
        delete process.env[key];
      } else {
        process.env[key] = original[key];
      }
    }
  });

  function loadConfig(memoryLimitBytes: number | null): SyntheticConfig {
    let config: SyntheticConfig | null = null;

    jest.isolateModules(() => {
      /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
      const isolatedMemoryUtil: typeof MemoryUtil = (
        require("Common/Server/Utils/Memory") as { default: typeof MemoryUtil }
      ).default;
      jest
        .spyOn(isolatedMemoryUtil, "getContainerMemoryLimitInBytes")
        .mockReturnValue(memoryLimitBytes);
      config = require("../Config") as SyntheticConfig;
      /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
    });

    return config as unknown as SyntheticConfig;
  }

  test("without a memory limit: 4 checks at a time of up to 1.5 GiB, and 16 waiting", () => {
    const config: SyntheticConfig = loadConfig(null);

    expect(config.PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY).toBe(4);
    expect(config.PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES).toBe(
      1536 * MIB,
    );
    expect(config.PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE).toBe(16);
    expect(config.PROBE_SYNTHETIC_MONITOR_MEMORY_BUDGET.note).toBeNull();
  });

  test("in 2 GiB: 1 check at a time of up to 1.5 GiB, and 4 waiting", () => {
    const config: SyntheticConfig = loadConfig(2048 * MIB);

    expect(config.PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY).toBe(1);
    expect(config.PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES).toBe(
      1536 * MIB,
    );
    expect(config.PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE).toBe(4);
    expect(config.PROBE_SYNTHETIC_MONITOR_MEMORY_BUDGET.note).toContain(
      "1 check at a time, each held to 1.5 GiB",
    );
  });

  test("in 2 GiB with the settings of a config.env from before #12132: kept, with a warning", () => {
    process.env["PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY"] = "4";
    process.env["PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES"] =
      "1610612736";

    const config: SyntheticConfig = loadConfig(2048 * MIB);

    expect(config.PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY).toBe(4);
    expect(config.PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES).toBe(
      1536 * MIB,
    );
    expect(config.PROBE_SYNTHETIC_MONITOR_MAX_QUEUE_SIZE).toBe(16);
    expect(config.PROBE_SYNTHETIC_MONITOR_MEMORY_BUDGET.note).toContain(
      "come to 6 GiB, more than the 1.6 GiB",
    );
  });

  test("an empty setting, as the compose files pass one, is fitted", () => {
    process.env["PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY"] = "";
    process.env["PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES"] = "";

    const config: SyntheticConfig = loadConfig(1536 * MIB);

    expect(config.PROBE_SYNTHETIC_MONITOR_MAX_CONCURRENCY).toBe(1);
    expect(config.PROBE_SYNTHETIC_MONITOR_MAX_PROCESS_TREE_RSS_BYTES).toBe(
      1152 * MIB,
    );
  });
});
