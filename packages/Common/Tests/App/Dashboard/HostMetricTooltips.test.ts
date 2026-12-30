import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  HOST_METRIC_DESCRIPTIONS,
  HostMetric,
} from "../../../../App/FeatureSet/Dashboard/src/Components/MetricDescriptions/HostMetricDescriptions";
import {
  activeStateMeta,
  computeSystemdAvailability,
  SystemdAvailability,
  unitTypeOf,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Host/Utils/SystemdUnits";
import {
  startupModeLabel,
  statusMeta,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Host/Utils/WindowsServices";
import {
  expectReadableDescriptionRecord,
  expectTitleExplained,
  MAX_DESCRIPTION_LENGTH,
} from "./MetricDescriptionRules";
import AggregationIntervalUtil from "../../../Types/BaseDatabase/AggregationIntervalUtil";
import { getHostMountUsage } from "../../../../App/FeatureSet/Dashboard/src/Components/Host/HostFilesystemsTable";
import { StorageUsageLevel } from "../../../Utils/Storage/StorageUsage";
import {
  HOST_DISK_FULL_PERCENT,
  HOST_DISK_NEAR_FULL_PERCENT,
  HOST_MEMORY_CRITICAL_PERCENT,
  HOST_MEMORY_HIGH_PERCENT,
} from "../../../Types/Host/HostHealth";
import {
  HOST_CPU_BUSY_PERCENT,
  HOST_LOAD_QUEUING_PERCENT,
  formatHostBytes,
  getHostUsageTone,
} from "../../../../App/FeatureSet/Dashboard/src/Pages/Host/Utils/HostFacts";

/*
 * The (i) texts on the Host pages: the overview, one process, one Windows
 * service, one systemd unit, and the three lists. Each text has to say what
 * the page ACTUALLY computes, so beyond the shared readability rules these
 * pin the facts a customer would otherwise get wrong - which window a tile
 * averages, what a percentage is a share of, where a count is capped - and
 * cross-check the labels a text quotes against the helpers that produce the
 * labels on screen.
 */

const HOST_VIEW_DIR: string = path.join(
  __dirname,
  "..",
  "..",
  "..",
  "..",
  "App",
  "FeatureSet",
  "Dashboard",
  "src",
  "Pages",
  "Host",
  "View",
);

function readPage(file: string): string {
  return fs.readFileSync(path.join(HOST_VIEW_DIR, file), "utf8");
}

const D: Record<HostMetric, string> = HOST_METRIC_DESCRIPTIONS;

/*
 * Every title a Host page shows beside an (i), and the text it explains
 * with. The wiring suite (App/Tests/Dashboard/HostMetricTooltipWiring)
 * pins that each page really pairs them this way.
 */
const TITLED: Array<[string, HostMetric]> = [
  ["Host Health", "hostHealth"],
  ["Booted", "booted"],
  ["CPU", "cpu"],
  ["Memory", "memory"],
  ["Filesystem", "filesystem"],
  ["Load avg (1m)", "loadAverage"],
  ["Processes", "processes"],
  ["Battery", "battery"],
  ["Temperature", "temperature"],
  ["Availability", "availabilityChart"],
  ["CPU", "cpuChart"],
  ["Memory", "memoryChart"],
  ["Disk space", "diskSpaceChart"],
  ["Network", "networkChart"],
  ["Battery", "batteryChart"],
  ["Temperature", "temperatureChart"],
  ["Used", "filesystemUtilization"],
  ["Free", "filesystemFree"],
  ["Size", "filesystemSize"],
  ["Process Count (cached)", "processCountCached"],
  ["CPU", "processCpu"],
  ["Memory (RSS)", "processMemoryRss"],
  ["Virtual Memory", "processVirtualMemory"],
  ["Threads", "processThreads"],
  ["CPU", "processCpuChart"],
  ["Memory (RSS)", "processMemoryRssChart"],
  ["Disk I/O", "processDiskIoChart"],
  ["Current Status", "serviceCurrentStatus"],
  ["Availability", "serviceAvailability"],
  ["Startup Mode", "serviceStartupMode"],
  ["State Changes", "serviceStateChanges"],
  ["Status timeline", "serviceStatusTimeline"],
  ["Current State", "unitCurrentState"],
  ["Availability", "unitAvailability"],
  ["Unit Type", "unitType"],
  ["State Changes", "unitStateChanges"],
  ["State timeline", "unitStateTimeline"],
  ["Status", "hostListStatus"],
  ["CPU", "hostListCpu"],
  ["Memory", "hostListMemory"],
  ["Disk", "hostListDisk"],
  ["CPU", "processListCpu"],
  ["Memory", "processListMemory"],
  ["Status", "serviceListStatus"],
  ["Startup", "serviceListStartup"],
  ["State", "unitListState"],
  ["Type", "unitListType"],
];

const FIVE_MINUTE_TILES: Array<HostMetric> = [
  "cpu",
  "memory",
  "processCpu",
  "processMemoryRss",
  "processVirtualMemory",
  "processThreads",
];

const PER_INTERVAL_CHARTS: Array<HostMetric> = [
  "cpuChart",
  "memoryChart",
  "diskSpaceChart",
  "processCpuChart",
  "processMemoryRssChart",
  "processDiskIoChart",
];

const LAST_15_MINUTE_LISTS: Array<HostMetric> = [
  "processListCpu",
  "processListMemory",
  "serviceListStatus",
  "unitListState",
];

// Every text that shows a process's CPU: the tile, the chart and the list.
const PROCESS_CPU_TEXTS: Array<HostMetric> = [
  "processCpu",
  "processCpuChart",
  "processListCpu",
];

// Word-boundary matchers, hoisted: eslint's wrap-regex fights prettier.
const RAW_METRIC_NAME: RegExp = /\b(system|process|windows|systemd)\.[a-z_]+/;
const PERCENTILE_TOKEN: RegExp = /\bp\d{2}\b/i;
const RATE_UNIT: RegExp = /bytes per second/i;
const WHOLE_RANGE: RegExp = /whole[- ]range/;
const RANGE_OR_AVERAGE: RegExp = /selected range|time range|averag/i;

describe("HOST_METRIC_DESCRIPTIONS reads well", () => {
  test("every text passes the shared rules and none repeats another", () => {
    expectReadableDescriptionRecord(D, "HOST_METRIC_DESCRIPTIONS");
  });

  test("every text stays small - at most 260 characters and two sentences", () => {
    for (const [key, text] of Object.entries(D)) {
      expect({ key, length: text.length }).toEqual({
        key,
        length: Math.min(text.length, 260),
      });
      expect(text.length).toBeLessThanOrEqual(MAX_DESCRIPTION_LENGTH);

      const sentences: number = text
        .split(/[.!?](?:\s|$)/)
        .filter((part: string): boolean => {
          return part.trim().length > 0;
        }).length;

      expect({ key, sentences: sentences <= 2 }).toEqual({
        key,
        sentences: true,
      });
    }
  });

  test.each(TITLED)(
    "%s (%s) is explained by its text",
    (title: string, key: HostMetric) => {
      expectTitleExplained(title, D[key]);
    },
  );

  test("the title table covers every key exactly once", () => {
    const keys: Array<string> = TITLED.map(
      (entry: [string, HostMetric]): string => {
        return entry[1];
      },
    );

    expect([...keys].sort()).toEqual(Object.keys(D).sort());
    expect(new Set(keys).size).toBe(keys.length);
  });

  test("no text names a percentile it would then have to explain", () => {
    for (const text of Object.values(D)) {
      expect(text).not.toMatch(PERCENTILE_TOKEN);
    }
  });

  test("raw metric names appear only where the customer needs them to act", () => {
    const naming: Array<string> = Object.entries(D)
      .filter((entry: [string, string]): boolean => {
        return RAW_METRIC_NAME.test(entry[1]);
      })
      .map((entry: [string, string]): string => {
        return entry[0];
      });

    /*
     * Threads and open fds are off by default in the collector; Booted
     * needs the hostmetrics `system` scraper a hand-written config may
     * leave out.
     */
    expect(naming).toEqual(["booted", "processThreads"]);
    expect(D.booted).toContain("system.uptime");
    expect(D.processThreads).toContain("process.threads");
    expect(D.processThreads).toContain("process.open_file_descriptors");
    expect(D.processThreads).toContain("turned on");
  });

  test("the one text shown as a visible caption is short", () => {
    /*
     * Detail has no tooltip slot, so "Process Count (cached)" shows its
     * text under the label - it has to stay a caption, not a paragraph.
     */
    expect(D.processCountCached.length).toBeLessThanOrEqual(200);
  });
});

describe("time windows are the ones the pages use", () => {
  test.each(FIVE_MINUTE_TILES)(
    "%s says it averages the last 5 minutes of the range",
    (key: HostMetric) => {
      expect(D[key]).toContain("averaged over the last 5 minutes of the range");
    },
  );

  test("overview CPU and memory admit the whole-range fallback on wide ranges", () => {
    /*
     * meanFromBuckets keeps buckets that START in the last 5 minutes; past
     * 12 hours a bucket is 15 minutes or wider, so usually none does and the
     * tile averages everything.
     */
    for (const key of ["cpu", "memory"] as Array<HostMetric>) {
      expect(D[key]).toContain("12 hours");
      expect(D[key]).toContain("whole-range average");
    }
  });

  test.each(FIVE_MINUTE_TILES)(
    "%s admits the whole-range fallback when nothing recent arrived",
    (key: HostMetric) => {
      /*
       * The same fallback fires when the last 5 minutes hold no bucket at
       * all - a host gone silent, a process that exited - so the tile shows
       * an old average instead of a dash. The text has to say so.
       */
      expect(D[key]).toContain("12 hours");
      expect(D[key]).toContain("no recent data");
      expect(D[key]).toMatch(WHOLE_RANGE);
    },
  );

  test.each(FIVE_MINUTE_TILES)(
    "%s says the wide-range fallback is usual, not certain",
    (key: HostMetric) => {
      /*
       * On a range over 12 hours a bucket STARTS inside the 5-minute tile
       * window only when a bucket boundary falls in it: with 15-minute
       * buckets that is a third of the time. So the tile is USUALLY - not
       * always - the whole-range average there.
       */
      expect(D[key]).toContain("usually");
    },
  );

  test("past 12 hours a bucket is at least three tile windows wide", () => {
    const end: Date = new Date("2026-09-24T12:00:00.000Z");
    const tileWindowMs: number = 5 * 60_000;

    const bucketMsFor: (hours: number) => number = (hours: number): number => {
      return AggregationIntervalUtil.getAggregationIntervalMs(
        AggregationIntervalUtil.getAggregationIntervalForWindow({
          startDate: new Date(end.getTime() - hours * 3_600_000),
          endDate: end,
        }),
      );
    };

    // Up to 12 hours a bucket is no wider than the tile window...
    expect(bucketMsFor(3)).toBeLessThanOrEqual(tileWindowMs);
    expect(bucketMsFor(12)).toBeLessThanOrEqual(tileWindowMs);
    // ...past it, a bucket starts in the window a third of the time at most.
    for (const hours of [13, 24, 72, 24 * 7, 24 * 30]) {
      expect(bucketMsFor(hours)).toBeGreaterThanOrEqual(3 * tileWindowMs);
    }
  });

  test("the pages really fall back to the whole range when no bucket is recent", () => {
    for (const page of ["Overview.tsx", "ProcessView.tsx"]) {
      const source: string = readPage(page);

      expect(source).toContain("t < tileWindowStartMs");
      expect(source).toContain("if (count === 0) {");
    }
  });

  test("the filesystem tile says it is a whole-range average, not a 5-minute one", () => {
    expect(D.filesystem).toContain("whole selected range");
    expect(D.filesystem).toContain("not the last 5 minutes");
    for (const key of [
      "filesystemSize",
      "filesystemFree",
      "filesystemUtilization",
    ] as Array<HostMetric>) {
      expect(D[key]).toContain("averaged over the selected range");
    }
  });

  test("load average and processes are the newest interval, not a mean", () => {
    expect(D.loadAverage).toContain("newest interval");
    expect(D.processes).toContain("newest interval");
    expect(D.loadAverage).not.toContain("5 minutes");
  });

  test.each(PER_INTERVAL_CHARTS)(
    "%s describes one value per interval",
    (key: HostMetric) => {
      expect(D[key]).toContain("each interval");
    },
  );

  test.each(LAST_15_MINUTE_LISTS)(
    "%s says the list ignores the time picker and reads the last 15 minutes",
    (key: HostMetric) => {
      expect(D[key]).toContain("last 15 minutes");
      expect(D[key]).not.toContain("selected range");
    },
  );

  test("the lists really look back 15 minutes", () => {
    expect(readPage("Processes.tsx")).toContain(
      "const PROCESS_LOOKBACK_MINUTES: number = 15;",
    );
    expect(readPage("Services.tsx")).toContain(
      "const SERVICE_LOOKBACK_MINUTES: number = 15;",
    );
    expect(readPage("SystemdUnits.tsx")).toContain(
      "const UNIT_LOOKBACK_MINUTES: number = 15;",
    );
  });

  test("the overview and process tiles really use a 5-minute window", () => {
    for (const page of ["Overview.tsx", "ProcessView.tsx"]) {
      expect(readPage(page)).toContain(
        "const TILE_WINDOW_MINUTES: number = 5;",
      );
    }
  });
});

describe("denominators, units and caps", () => {
  test("CPU texts say 100% is every core, not one core", () => {
    expect(D.cpu).toContain("across all cores");
    expect(D.cpu).toContain("100% means every core was busy");
    expect(D.cpuChart).toContain("100% means every core was busy");
    // The tile and the chart both add user and system time - one wording.
    for (const key of ["cpu", "cpuChart"] as Array<HostMetric>) {
      expect(D[key]).toContain(
        "spent running programs and the operating system",
      );
    }
    expect(D.cpuChart).toContain("(user plus system time)");
    expect(D.cpuChart).not.toContain("busy share");
    expect(D.processCpu).toContain("share of all host CPU cores");
    expect(D.processCpuChart).toContain("total CPU capacity");
    expect(D.processListCpu).toContain("all cores together");
  });

  test("load average is compared with the core count and can pass 100%", () => {
    expect(D.loadAverage).toContain("number of cores");
    expect(D.loadAverage).toContain("over 100% means work is queuing");
    /*
     * The tile turns amber exactly there, and never red: the rules call a
     * high load one to look at, never critical (the host's UI review - the
     * bar was red from 100% beside an amber "15-minute load" in Needs
     * attention).
     */
    expect(HOST_LOAD_QUEUING_PERCENT).toBe(100);
    const overview: string = readPage("Overview.tsx");
    expect(overview).toContain("warn: HOST_LOAD_QUEUING_PERCENT,");
    expect(overview).not.toContain("thresholds={{ warn: 70, danger: 100 }}");
  });

  test("filesystem percentages are df's Use%, space reserved for root left out", () => {
    /*
     * used / (used + free), as df and the collector's
     * system.filesystem.utilization work it out - so the tile, the chart,
     * the table, the Hosts list and High Filesystem Usage say one number.
     * Size still counts the reserved space; Free never does (#9647).
     */
    for (const key of [
      "filesystem",
      "diskSpaceChart",
      "filesystemUtilization",
      "hostListDisk",
    ] as Array<HostMetric>) {
      expect(D[key]).toContain("df's Use%");
      expect(D[key]).toContain("reserved for root not counted");
    }
    expect(D.filesystemSize).toContain(
      "used, free and the space reserved for root added up",
    );
    expect(D.filesystemFree).toContain("reserved for root is not counted");
    expect(D.filesystem).toContain("fullest filesystem");
    expect(D.diskSpaceChart).toContain("same mount as the Filesystem tile");
    expect(readPage("Overview.tsx")).toContain("used / (used + free)");
  });

  test("the filesystem utilization bar colours match the table and Needs attention", () => {
    expect(D.filesystemUtilization).toContain("amber above 85%");
    expect(D.filesystemUtilization).toContain("red above 95%");
    expect(HOST_DISK_NEAR_FULL_PERCENT).toBe(85);
    expect(HOST_DISK_FULL_PERCENT).toBe(95);

    // The shared bar the Filesystems table draws (HostFilesystemsTable).
    const level: (percent: number) => StorageUsageLevel | undefined = (
      percent: number,
    ): StorageUsageLevel | undefined => {
      return getHostMountUsage({ usedBytes: percent, freeBytes: 100 - percent })
        ?.level;
    };
    expect(level(85)).toBe(StorageUsageLevel.Normal);
    expect(level(85.1)).toBe(StorageUsageLevel.Warning);
    expect(level(95)).toBe(StorageUsageLevel.Warning);
    expect(level(95.1)).toBe(StorageUsageLevel.Critical);
  });

  /*
   * The Overview writes its sizes with the host pages' one formatter
   * (formatHostBytes, issue #7417), which counts in 1024s as the tooltip
   * says: 1,024 MiB is "1.0 GiB".
   */
  test("sizes are called out as 1024-based, as formatMemoryBytes renders them", () => {
    expect(D.filesystemSize).toContain("1024-based");
    expect(D.filesystemSize).toContain("1 GiB is 1,024 MiB");
    expect(readPage("Overview.tsx")).toContain(
      "const formatMemoryBytes: (bytes: number | null | undefined) => string =\n  formatHostBytes;",
    );
    expect(formatHostBytes(1024 * 1024 ** 2)).toBe("1.0\u00A0GiB");
    expect(formatHostBytes(1023 * 1024 ** 2)).toBe("1023\u00A0MiB");
    expect(formatHostBytes(1536)).toBe("1.5\u00A0KiB");
  });

  test("process memory is compared with the host's total RAM", () => {
    expect(D.processMemoryRss).toContain("host's total RAM");
    expect(D.processListMemory).toContain("host's total RAM");
  });

  test("the process list memory bar colours match memBarColor", () => {
    const processes: string = readPage("Processes.tsx");

    expect(D.processListMemory).toContain("amber at 10%");
    expect(D.processListMemory).toContain("red at 20%");
    expect(processes).toContain("if (value >= 20) {");
    expect(processes).toContain("if (value >= 10) {");
  });

  test("network is bytes per second, summed over every interface, loopback included", () => {
    expect(D.networkChart).toMatch(RATE_UNIT);
    expect(D.networkChart).toContain("(In)");
    expect(D.networkChart).toContain("(Out)");
    expect(D.networkChart).toContain("every network interface");
    expect(D.networkChart).toContain("loopback");
    expect(D.processDiskIoChart).toMatch(RATE_UNIT);
  });

  test("service and unit availability name the 2,000-sample cap the pages fetch", () => {
    for (const key of [
      "serviceAvailability",
      "unitAvailability",
    ] as Array<HostMetric>) {
      expect(D[key]).toContain("newest 2,000 samples");
      expect(D[key]).toContain("capped");
    }

    expect(readPage("ServiceView.tsx")).toContain(
      "const SAMPLE_FETCH_LIMIT: number = 2000;",
    );
    expect(readPage("SystemdUnitView.tsx")).toContain(
      "const SAMPLE_FETCH_LIMIT: number = 2000;",
    );
  });

  test("the cached process count says it is not live, and how often it moves", () => {
    /*
     * Host.processCount is written by ingest through ResourceHeartbeat, whose
     * enrichment gate admits one write per 60-second window (plus up to 25%
     * jitter) - "about once a minute", not "every few minutes".
     */
    expect(D.processCountCached).toContain("any state");
    expect(D.processCountCached).toContain("at most about once a minute");
    expect(D.processes).toContain("at most about once a minute");
    expect(D.processes).not.toContain("every few minutes");
    // The total is the tile's sublabel, printed under the number.
    expect(D.processes).toContain("the total on the line below");
  });

  test("the cached process count's refresh rate is the host heartbeat window", () => {
    /*
     * The metrics ingest's host enrichment (ou-telemetry's host_readings.rs)
     * writes Host.processCount with the host's other facts and readings
     * through the host's heartbeat, as Node's HostService.updateLastSeen
     * did: at most once a sixty-second window, across every ingest process
     * (#14649).
     */
    const readRust: (file: string) => string = (file: string): string => {
      return fs
        .readFileSync(
          path.resolve(__dirname, "../../../../../rust/crates", file),
          "utf8",
        )
        .replace(/\s+/g, " ");
    };
    const hostReadings: string = readRust("ou-telemetry/src/host_readings.rs");
    expect(hostReadings).toContain(
      "heartbeat::write_heartbeat( pool, &heartbeat::HOST,",
    );
    expect(hostReadings).toContain(
      'metadata.push(("processCount", MetadataValue::Integer(count)));',
    );
    expect(hostReadings).not.toContain('r#"UPDATE "Host"');

    const heartbeat: string = readRust(
      "ou-telemetry/src/inventory/heartbeat.rs",
    );
    const hostStart: number = heartbeat.indexOf(
      "pub const HOST: HeartbeatTarget = HeartbeatTarget {",
    );
    expect(hostStart).toBeGreaterThan(-1);
    const host: string = heartbeat.slice(
      hostStart,
      heartbeat.indexOf("};", hostStart),
    );
    expect(host).toContain('table: "Host",');
    expect(host).toContain('cache_namespace: "host-last-seen",');
    expect(host).toContain("throttle_seconds: 60,");
  });

  test("the Windows fallback of the Processes tile is disclosed", () => {
    expect(D.processes).toContain("Windows");
    expect(D.processes).toContain("every process seen in the last 5 minutes");
  });

  test("the availability chart explains the uptime badge and the unjudged edge", () => {
    expect(D.availabilityChart).toContain("uptime badge");
    expect(D.availabilityChart).toContain("Up if");
    expect(D.availabilityChart).toContain("Down if");
    expect(D.availabilityChart).toContain("newest interval is not judged");
  });
});

describe("honest about how process CPU is read", () => {
  test.each(PROCESS_CPU_TEXTS)(
    "%s says it adds user and system time and leaves wait out",
    (key: HostMetric) => {
      /*
       * The tile, the chart and the list all add a process's user and system
       * readings (Pages/Host/Utils/Processes.ts) - the chart and tile per
       * interval, the list at the newest scrape. Wait is time blocked on
       * disk, not CPU, so each text says it is not counted.
       */
      expect(D[key]).toContain("(user plus system time)");
      expect(D[key]).toContain("waiting on disk is left out");
    },
  );

  test.each(PROCESS_CPU_TEXTS)(
    "%s no longer warns that it reads low",
    (key: HostMetric) => {
      // What the tile and chart said while they averaged the three readings.
      expect(D[key]).not.toContain("a third of the real use");
      expect(D[key]).not.toContain("averaged, not added");
      expect(D[key]).not.toContain("instead of adding them");
      expect(D[key]).not.toContain("user, system and wait");
      // What the list said while it kept whichever reading came back first.
      expect(D[key]).not.toContain("only one of them");
      expect(D[key]).not.toContain("can read low");
    },
  );

  test("the pages read process CPU the way the texts describe", () => {
    /*
     * Both pages leave the adding up to the tested module, so the texts
     * above stay true only while they keep handing it their readings. The
     * process page has to ask for one average per mode: an Avg over every
     * reading in a bucket is the third-of-the-real-use number it drew
     * before. It never filters on `state` equality either, which would drop
     * the readings that carry only `cpu.mode`.
     */
    const processView: string = readPage("ProcessView.tsx");
    const processes: string = readPage("Processes.tsx");

    expect(processView).toContain(
      "cpuAggregate.groupByAttributeKeys = [...PROCESS_CPU_MODE_ATTRIBUTE_KEYS];",
    );
    expect(processView).toContain("processCpuWaitExclusion(),");
    expect(processView).toContain(
      "data: buildProcessCpuSeries(cpuResult.data || []).map(",
    );
    expect(processView).toContain("aggregateBy: cpuAggregate,");
    expect(processView).not.toContain('"process.cpu.utilization"');
    expect(processView).not.toContain('state: "user"');
    expect(processes).toContain(
      "const rollup: ProcessRollup = buildProcessRows({",
    );
    expect(processes).toContain("processCpuWaitExclusion(),");
    expect(processes).not.toContain("first datapoint per key");
  });
});

describe("state texts quote the labels the pages render", () => {
  test("Windows status texts use statusMeta's labels", () => {
    for (const code of [4, 1, 7]) {
      const label: string = statusMeta(code).label;

      expect(D.serviceCurrentStatus).toContain(label);
      expect(D.serviceListStatus).toContain(label);
    }
    expect(D.serviceAvailability).toContain(statusMeta(4).label);
  });

  test("Windows status texts cover all four in-progress states", () => {
    /*
     * statusMeta has four pending states: start (2), stop (3), continue (5,
     * resuming a paused service) and pause (6). The texts name each one in
     * plain words rather than quoting "Continue pending".
     */
    expect(
      [2, 3, 5, 6].map((code: number): string => {
        return statusMeta(code).label;
      }),
    ).toEqual([
      "Start pending",
      "Stop pending",
      "Continue pending",
      "Pause pending",
    ]);

    for (const key of [
      "serviceCurrentStatus",
      "serviceListStatus",
    ] as Array<HostMetric>) {
      expect(D[key]).toContain(
        "a start, stop, pause or resume still in progress",
      );
    }
  });

  test("startup texts use startupModeLabel's labels", () => {
    for (const mode of [
      "auto_start",
      "demand_start",
      "disabled",
      "boot_start",
      "system_start",
    ]) {
      const label: string = startupModeLabel(mode);

      expect(D.serviceStartupMode).toContain(label);
      expect(D.serviceListStartup).toContain(label);
    }
  });

  test("systemd state texts use activeStateMeta's labels", () => {
    for (const state of ["active", "inactive", "failed", "activating"]) {
      expect(D.unitCurrentState).toContain(activeStateMeta(state).label);
    }
    for (const state of ["active", "failed"]) {
      expect(D.unitListState).toContain(activeStateMeta(state).label);
    }
    expect(D.unitListState).toContain(activeStateMeta(null).label);
  });

  // #6731: the kinds as the page shows them - as systemd writes them.
  test("unit type texts name the kinds as unitTypeOf reads them", () => {
    expect(D.unitType).toContain(`: ${unitTypeOf("nginx.service")} (`);
    expect(D.unitType).toContain(`, ${unitTypeOf("docker.socket")},`);
    expect(D.unitType).toContain(`, ${unitTypeOf("logrotate.timer")},`);
    expect(D.unitType).toContain(`, ${unitTypeOf("var-lib.mount")},`);
    expect(D.unitType).toContain(` ${unitTypeOf("multi-user.target")} and`);
    expect(D.unitListType).toContain(` ${unitTypeOf("nginx.service")} for`);
    expect(D.unitListType).toContain(` ${unitTypeOf("logrotate.timer")} for`);
    // Not the title-cased words the page no longer shows.
    for (const word of ["Service", "Socket", "Timer", "Mount", "Target"]) {
      expect(D.unitType).not.toContain(word);
      expect(D.unitListType).not.toContain(word);
    }
  });

  test("unit availability counts Reloading as not active, as the text says", () => {
    const availability: SystemdAvailability = computeSystemdAvailability([
      { time: new Date(0), state: "active" },
      { time: new Date(30_000), state: "reloading" },
      { time: new Date(60_000), state: "active" },
      { time: new Date(90_000), state: "refreshing" },
    ]);

    expect(availability.percent).toBe(50);
    expect(D.unitAvailability).toContain("Reloading counts as not active");
    expect(D.unitAvailability).toContain("Active");
  });

  test("timelines say they show the worst state, as the Min x-axis does", () => {
    expect(D.serviceStatusTimeline).toContain("worst status");
    expect(D.unitStateTimeline).toContain("worst state");
    expect(readPage("ServiceView.tsx")).toContain(
      "aggregateType: XAxisAggregateType.Min",
    );
    expect(readPage("SystemdUnitView.tsx")).toContain(
      "aggregateType: XAxisAggregateType.Min",
    );
  });

  test("state-change counts admit what sampling cannot see", () => {
    expect(D.serviceStateChanges).toContain("between two samples is not seen");
    expect(D.unitStateChanges).toContain("between two samples is not seen");
  });
});

describe("the Hosts list's Status, CPU, Memory and Disk read what the host last reported", () => {
  /*
   * The columns show the readings ingest keeps on the host's record
   * (HostReadingsScan, through ResourceHeartbeat), and under the bars
   * Host.cpuCores and Host.totalMemoryBytes - not telemetry fetched for a
   * range. Each claim of the texts is pinned to the code that fills the
   * columns.
   */
  const REPO_ROOT: string = path.resolve(__dirname, "../../../../..");
  const domainSweeps: string = fs.readFileSync(
    path.join(
      REPO_ROOT,
      "rust/crates/ou-workers/src/executors/domain_sweeps.rs",
    ),
    "utf8",
  );
  const hostDocs: string = fs.readFileSync(
    path.join(HOST_VIEW_DIR, "..", "Utils", "DocumentationMarkdown.ts"),
    "utf8",
  );

  const LIST_TEXTS: Array<HostMetric> = [
    "hostListStatus",
    "hostListCpu",
    "hostListMemory",
    "hostListDisk",
  ];

  test("CPU's cores are the logical CPU count, so hyperthreads count", () => {
    // The setup guide turns the (off-by-default) logical count on.
    expect(hostDocs).toContain("system.cpu.logical.count:");
    expect(D.hostListCpu).toContain("its logical cores");
    expect(D.hostListCpu).toContain("(user plus system time)");
  });

  test("Memory's total RAM is every memory state added up", () => {
    expect(D.hostListMemory).toContain("its total RAM");
    expect(D.hostListMemory).toContain(
      "not counting file cache the system can free",
    );
  });

  test("the readings ride the host heartbeat, so 'about once a minute'", () => {
    for (const key of [
      "hostListCpu",
      "hostListMemory",
      "hostListDisk",
    ] as Array<HostMetric>) {
      expect(D[key]).toContain(
        "from the host's last report, updated about once a minute",
      );
    }
  });

  test("Status quotes the lines Needs attention draws, and when a host stops reporting", () => {
    expect(D.hostListStatus).toContain(
      `a filesystem or memory past ${HOST_DISK_FULL_PERCENT}%`,
    );
    expect(HOST_MEMORY_CRITICAL_PERCENT).toBe(HOST_DISK_FULL_PERCENT);
    // CleanupStaleHosts flips a silent host to disconnected.
    expect(domainSweeps).toContain('"Host:CleanupStaleHosts"');
    expect(domainSweeps).toContain(
      'mark_stale_collectors_disconnected(&self.deps, "Host"',
    );
    expect(D.hostListStatus).toContain(
      "Not reporting when nothing has arrived for 15 minutes",
    );
  });

  test("each bar's colours are the ones its text quotes", () => {
    expect(D.hostListCpu).toContain(`Amber above ${HOST_CPU_BUSY_PERCENT}%.`);
    expect(getHostUsageTone("cpu", HOST_CPU_BUSY_PERCENT)).toBe("positive");
    expect(getHostUsageTone("cpu", HOST_CPU_BUSY_PERCENT + 0.1)).toBe(
      "warning",
    );
    // A busy CPU is a host at work: never red.
    expect(getHostUsageTone("cpu", 100)).toBe("warning");

    expect(D.hostListMemory).toContain(
      `Amber above ${HOST_MEMORY_HIGH_PERCENT}%, red above ${HOST_MEMORY_CRITICAL_PERCENT}%.`,
    );
    expect(getHostUsageTone("memory", HOST_MEMORY_HIGH_PERCENT)).toBe(
      "positive",
    );
    expect(getHostUsageTone("memory", HOST_MEMORY_HIGH_PERCENT + 0.1)).toBe(
      "warning",
    );
    expect(getHostUsageTone("memory", HOST_MEMORY_CRITICAL_PERCENT + 0.1)).toBe(
      "danger",
    );

    expect(D.hostListDisk).toContain(
      `Amber above ${HOST_DISK_NEAR_FULL_PERCENT}%, red above ${HOST_DISK_FULL_PERCENT}%.`,
    );
    expect(getHostUsageTone("disk", HOST_DISK_NEAR_FULL_PERCENT)).toBe(
      "positive",
    );
    expect(getHostUsageTone("disk", HOST_DISK_NEAR_FULL_PERCENT + 0.1)).toBe(
      "warning",
    );
    expect(getHostUsageTone("disk", HOST_DISK_FULL_PERCENT + 0.1)).toBe(
      "danger",
    );
  });

  test.each(LIST_TEXTS)(
    "%s claims no time range or average - the list has no time picker",
    (key: HostMetric) => {
      expect(D[key]).not.toMatch(RANGE_OR_AVERAGE);
    },
  );
});
