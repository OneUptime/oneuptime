import { afterAll, beforeAll, describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * Inverted classic-monitor batching (#11924, #12026): configuring many
 * concurrent workers (PROBE_MONITORING_WORKERS > 10) with tiny batches
 * (PROBE_MONITOR_FETCH_LIMIT < 10) multiplies HTTP /monitor/list calls and
 * Postgres claim queries without adding throughput. These tests pin the
 * helper exported from Config.ts and verify Index.ts emits the startup
 * warning.
 */

interface InvertedBatchingConfig {
  PROBE_MONITORING_WORKERS: number;
  PROBE_MONITOR_FETCH_LIMIT: number;
  isInvertedMonitorBatching: (data: {
    monitoringWorkers: number;
    monitorFetchLimit: number;
  }) => boolean;
  getInvertedMonitorBatchingWarning: (data: {
    monitoringWorkers: number;
    monitorFetchLimit: number;
  }) => string | null;
}

const KEYS: Array<string> = [
  "PROBE_MONITORING_WORKERS",
  "PROBE_MONITOR_FETCH_LIMIT",
  "ONEUPTIME_URL",
  "PROBE_KEY",
];

const original: Record<string, string | undefined> = {};

function loadConfig(values: Record<string, string>): InvertedBatchingConfig {
  delete process.env["PROBE_MONITORING_WORKERS"];
  delete process.env["PROBE_MONITOR_FETCH_LIMIT"];

  for (const [key, value] of Object.entries(values)) {
    process.env[key] = value;
  }

  let loaded: InvertedBatchingConfig | null = null;
  jest.isolateModules(() => {
    /* eslint-disable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
    loaded = require("../Config") as InvertedBatchingConfig;
    /* eslint-enable @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires */
  });

  return loaded!;
}

describe("inverted classic-monitor batching config self-check (#11924)", () => {
  beforeAll(() => {
    for (const key of KEYS) {
      original[key] = process.env[key];
    }

    process.env["ONEUPTIME_URL"] = "http://oneuptime.test";
    process.env["PROBE_KEY"] = "test-probe-key";
  });

  afterAll(() => {
    for (const [key, value] of Object.entries(original)) {
      if (value === undefined) {
        delete process.env[key];
      } else {
        process.env[key] = value;
      }
    }
  });

  test("defaults (10 workers, 50 fetch limit) are balanced and produce no warning", () => {
    const cfg: InvertedBatchingConfig = loadConfig({});

    expect(cfg.PROBE_MONITORING_WORKERS).toBe(10);
    expect(cfg.PROBE_MONITOR_FETCH_LIMIT).toBe(50);
    expect(
      cfg.isInvertedMonitorBatching({
        monitoringWorkers: cfg.PROBE_MONITORING_WORKERS,
        monitorFetchLimit: cfg.PROBE_MONITOR_FETCH_LIMIT,
      }),
    ).toBe(false);
    expect(
      cfg.getInvertedMonitorBatchingWarning({
        monitoringWorkers: cfg.PROBE_MONITORING_WORKERS,
        monitorFetchLimit: cfg.PROBE_MONITOR_FETCH_LIMIT,
      }),
    ).toBeNull();
  });

  test("flags PROBE_MONITORING_WORKERS > 10 with PROBE_MONITOR_FETCH_LIMIT < 10 and produces actionable warning", () => {
    const cfg: InvertedBatchingConfig = loadConfig({
      PROBE_MONITORING_WORKERS: "25",
      PROBE_MONITOR_FETCH_LIMIT: "4",
    });

    expect(cfg.PROBE_MONITORING_WORKERS).toBe(25);
    expect(cfg.PROBE_MONITOR_FETCH_LIMIT).toBe(4);
    expect(
      cfg.isInvertedMonitorBatching({
        monitoringWorkers: cfg.PROBE_MONITORING_WORKERS,
        monitorFetchLimit: cfg.PROBE_MONITOR_FETCH_LIMIT,
      }),
    ).toBe(true);

    const warning: string | null = cfg.getInvertedMonitorBatchingWarning({
      monitoringWorkers: cfg.PROBE_MONITORING_WORKERS,
      monitorFetchLimit: cfg.PROBE_MONITOR_FETCH_LIMIT,
    });

    expect(warning).not.toBeNull();
    expect(warning).toContain("PROBE_MONITORING_WORKERS=25");
    expect(warning).toContain("PROBE_MONITOR_FETCH_LIMIT=4");
    expect(warning).toContain("Postgres");
    expect(warning).toContain("Increase PROBE_MONITOR_FETCH_LIMIT");
    expect(warning).toContain("reduce PROBE_MONITORING_WORKERS");
  });

  test("boundary values (workers=10, fetchLimit=9 and workers=11, fetchLimit=10) do not warn", () => {
    const cfg: InvertedBatchingConfig = loadConfig({});

    expect(
      cfg.getInvertedMonitorBatchingWarning({
        monitoringWorkers: 10,
        monitorFetchLimit: 9,
      }),
    ).toBeNull();
    expect(
      cfg.getInvertedMonitorBatchingWarning({
        monitoringWorkers: 11,
        monitorFetchLimit: 10,
      }),
    ).toBeNull();
  });

  test("Index.ts logs the inverted batching warning and runs startup capability checks", () => {
    const indexSource: string = fs.readFileSync(
      path.join(__dirname, "..", "Index.ts"),
      "utf8",
    );

    expect(indexSource).toContain("getInvertedMonitorBatchingWarning");
    expect(indexSource).toContain(
      "ProbeCapabilityCheck.checkPlaywrightReadiness()",
    );
    expect(indexSource).toContain(
      "ProbeCapabilityCheck.startPeriodicRecheck()",
    );
  });
});
