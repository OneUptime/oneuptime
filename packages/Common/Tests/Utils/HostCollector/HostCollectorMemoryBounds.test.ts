import { describe, expect, test } from "@jest/globals";
import yaml from "js-yaml";
import HostCollectorConfigPolicy from "../../../Server/Utils/HostCollector/HostCollectorConfigPolicy";
import { HostCollectorOsType } from "../../../Types/HostCollector/HostCollector";
import {
  ALL_HOST_FEATURES,
  HOST_COLLECTOR_MEMORY_LIMIT_MIB,
  HOST_COLLECTOR_MEMORY_SPIKE_LIMIT_MIB,
  HOST_COLLECTOR_SENDING_QUEUE_MIB,
  UNKNOWN_HOST_FEATURES,
  getHostCollectorDefaultConfig,
} from "../../../Utils/HostCollector/HostCollectorDefaultConfig";
import {
  MemoryBoundsState,
  addMemoryBounds,
  checkMemoryBounds,
  getDefaultExporterBounds,
  getDefaultMemoryLimiter,
} from "../../../Utils/HostCollector/HostCollectorMemoryBounds";

/*
 * A COLLECTOR CONFIG THAT LETS ITS HOSTS' COLLECTORS GROW WHILE ONEUPTIME
 * IS AWAY SAYS SO, AND ONEUPTIME'S LIMITS ARE ADDED WITHOUT TOUCHING THE
 * REST OF IT (#12486).
 *
 * Since #12446, OneUptime's default host collector config runs
 * memory_limiter first in every pipeline, and its exporter holds at most
 * 32 MiB per signal and gives a request up after two minutes. A Collector
 * Config copied from the default before then, or written by hand, may have
 * neither: with OneUptime away for 15 minutes, a busy host's collector
 * held about 750 MiB, against 220 MiB. The config's page and the Collector
 * Configs list read that from its YAML, and the page offers OneUptime's
 * limits - added into the person's own text, every other line and comment
 * as they wrote it, read back to hold exactly the default's limits before
 * it is offered. Queue or retry settings of the person's own are never
 * rewritten.
 */

type Config = Record<string, unknown>;

function read(text: string): Config {
  return yaml.load(text, { schema: yaml.CORE_SCHEMA, json: false }) as Config;
}

function sectionOf(text: string, section: string): Record<string, Config> {
  return read(text)[section] as Record<string, Config>;
}

function pipelinesOf(text: string): Record<string, Config> {
  return (read(text)["service"] as Config)["pipelines"] as Record<
    string,
    Config
  >;
}

// Every line of `before` is in `after`, in order: nothing removed or reworded.
function keepsEveryLine(before: string, after: string): boolean {
  const afterLines: Array<string> = after.split(/\r?\n/);
  let at: number = 0;

  for (const line of before.split(/\r?\n/)) {
    const found: number = afterLines.indexOf(line, at);

    if (found === -1) {
      return false;
    }

    at = found + 1;
  }

  return true;
}

/*
 * A Linux config copied from OneUptime's default before #12446: no
 * memory_limiter, the exporter's own queue and retries, and the batch's
 * 200 ms.
 */
const OLD_DEFAULT: string = `# OneUptime's default config for Linux hosts.
receivers:
  host_metrics:
    collection_interval: 30s
    scrapers:
      cpu:
      memory:

  journald:
    priority: info

processors:
  # Stamps host.name, host.id and os.type: this is how OneUptime files the
  # telemetry under this host. Keep it in every pipeline.
  resource_detection:
    detectors: [system, env]
  batch:

exporters:
  # Sends to the OneUptime this host was installed with, with its key.
  otlp_http/oneuptime:
    endpoint: \${env:ONEUPTIME_URL}/otlp
    headers:
      x-oneuptime-token: \${env:ONEUPTIME_INGESTION_KEY}

service:
  pipelines:
    metrics:
      receivers: [host_metrics]
      processors: [resource_detection, batch]
      exporters: [otlp_http/oneuptime]
    logs:
      receivers: [journald]
      processors: [resource_detection, batch]
      exporters: [otlp_http/oneuptime]
`;

// A project's own config, with a limiter and a queue of its own.
const OWN_LIMITS: string = `receivers:
  host_metrics:
    scrapers:
      cpu:

processors:
  # Ours: these hosts are small.
  memory_limiter:
    check_interval: 2s
    limit_mib: 128
  batch:

exporters:
  otlp_http/oneuptime:
    endpoint: \${env:ONEUPTIME_URL}/otlp
    sending_queue:
      sizer: bytes
      queue_size: 8388608

service:
  pipelines:
    metrics:
      receivers: [host_metrics]
      processors: [memory_limiter, batch]
      exporters: [otlp_http/oneuptime]
`;

describe("what a config keeps while OneUptime is away", () => {
  test("OneUptime's default for every system has both limits", () => {
    for (const config of [
      getHostCollectorDefaultConfig(
        HostCollectorOsType.Linux,
        ALL_HOST_FEATURES,
      ),
      getHostCollectorDefaultConfig(
        HostCollectorOsType.Linux,
        UNKNOWN_HOST_FEATURES,
      ),
      getHostCollectorDefaultConfig(HostCollectorOsType.Windows),
      getHostCollectorDefaultConfig(HostCollectorOsType.MacOS),
    ]) {
      expect(checkMemoryBounds(config)).toEqual({
        state: MemoryBoundsState.Bounded,
        pipelines: [],
        exporters: [],
      });
    }
  });

  test("a config from the old default is flagged: every pipeline, and its exporter", () => {
    expect(checkMemoryBounds(OLD_DEFAULT)).toEqual({
      state: MemoryBoundsState.Unbounded,
      pipelines: ["metrics", "logs"],
      exporters: ["otlp_http/oneuptime"],
    });
  });

  test("a hand-written config with a limiter and a bounded queue of its own is not", () => {
    expect(checkMemoryBounds(OWN_LIMITS).state).toBe(MemoryBoundsState.Bounded);
  });

  test("a limiter by another name counts, wherever the pipeline has it", () => {
    expect(
      checkMemoryBounds(
        OWN_LIMITS.replace(/memory_limiter/g, "memory_limiter/small").replace(
          "[memory_limiter/small, batch]",
          "[batch, memory_limiter/small]",
        ),
      ).state,
    ).toBe(MemoryBoundsState.Bounded);
  });

  test("a queue counted in requests is unbounded, however many: each request may be any size", () => {
    for (const queue of [
      "    sending_queue:\n      queue_size: 100\n",
      "    sending_queue:\n      sizer: requests\n      queue_size: 100\n",
      "    sending_queue:\n      enabled: true\n",
    ]) {
      const config: string = OWN_LIMITS.replace(
        "    sending_queue:\n      sizer: bytes\n      queue_size: 8388608\n",
        queue,
      );

      expect({ queue, check: checkMemoryBounds(config) }).toEqual({
        queue,
        check: {
          state: MemoryBoundsState.Unbounded,
          pipelines: [],
          exporters: ["otlp_http/oneuptime"],
        },
      });
    }
  });

  test("a queue counted in bytes or items, kept on disk, or turned off is bounded", () => {
    for (const queue of [
      "    sending_queue:\n      sizer: items\n      queue_size: 5000\n",
      "    sending_queue:\n      storage: file_storage\n",
      "    sending_queue:\n      enabled: false\n",
    ]) {
      const config: string = OWN_LIMITS.replace(
        "    sending_queue:\n      sizer: bytes\n      queue_size: 8388608\n",
        queue,
      );

      expect({ queue, state: checkMemoryBounds(config).state }).toEqual({
        queue,
        state: MemoryBoundsState.Bounded,
      });
    }
  });

  test("only the exporters to OneUptime queue what they send, and only those a pipeline uses", () => {
    const config: string = OWN_LIMITS.replace(
      "exporters:\n",
      "exporters:\n  otlp_http/unused:\n    endpoint: http://localhost:4318\n  debug:\n    verbosity: basic\n",
    ).replace(
      "exporters: [otlp_http/oneuptime]",
      "exporters: [otlp_http/oneuptime, debug]",
    );

    expect(checkMemoryBounds(config).state).toBe(MemoryBoundsState.Bounded);
  });

  test("a config that does not read, or has no pipelines, says nothing", () => {
    for (const config of [
      undefined,
      null,
      "",
      "receivers: [",
      "- a list",
      "receivers:\n  journald:\n",
      "service:\n  pipelines: {}\n",
    ]) {
      expect(checkMemoryBounds(config).state).toBe(
        MemoryBoundsState.Unreadable,
      );
      expect(addMemoryBounds(config)).toBeNull();
    }
  });
});

describe("OneUptime's limits, added to a config from the old default", () => {
  const added: string = addMemoryBounds(OLD_DEFAULT) as string;

  test("are offered", () => {
    expect(added).not.toBeNull();
  });

  test("the default's memory_limiter goes at the top of the processors, first in every pipeline", () => {
    const processors: Record<string, Config> = sectionOf(added, "processors");

    expect(Object.keys(processors)).toEqual([
      "memory_limiter",
      "resource_detection",
      "batch",
    ]);
    expect(processors["memory_limiter"]).toEqual({
      check_interval: "1s",
      limit_mib: HOST_COLLECTOR_MEMORY_LIMIT_MIB,
      spike_limit_mib: HOST_COLLECTOR_MEMORY_SPIKE_LIMIT_MIB,
    });
    expect(pipelinesOf(added)["metrics"]!["processors"]).toEqual([
      "memory_limiter",
      "resource_detection",
      "batch",
    ]);
    expect(pipelinesOf(added)["logs"]!["processors"]).toEqual([
      "memory_limiter",
      "resource_detection",
      "batch",
    ]);
  });

  test("the exporter holds at most the default's bytes per signal, and gives a request up after two minutes", () => {
    const exporter: Config = sectionOf(added, "exporters")[
      "otlp_http/oneuptime"
    ]!;

    expect(exporter["sending_queue"]).toEqual({
      enabled: true,
      num_consumers: 4,
      sizer: "bytes",
      queue_size: HOST_COLLECTOR_SENDING_QUEUE_MIB * 1024 * 1024,
    });
    expect(exporter["retry_on_failure"]).toEqual({
      enabled: true,
      initial_interval: "5s",
      max_interval: "30s",
      max_elapsed_time: "120s",
    });
    // Its own settings, as they were.
    expect(exporter["endpoint"]).toBe("${env:ONEUPTIME_URL}/otlp");
    expect(exporter["headers"]).toEqual({
      "x-oneuptime-token": "${env:ONEUPTIME_INGESTION_KEY}",
    });
  });

  test("they are the default's own, as its config writes them", () => {
    const linux: string = getHostCollectorDefaultConfig(
      HostCollectorOsType.Linux,
      ALL_HOST_FEATURES,
    );

    expect(getDefaultMemoryLimiter()).toEqual(
      sectionOf(linux, "processors")["memory_limiter"],
    );
    expect(sectionOf(linux, "exporters")["otlp_http/oneuptime"]).toEqual(
      expect.objectContaining(getDefaultExporterBounds()),
    );
    expect(Object.keys(getDefaultExporterBounds())).toEqual([
      "retry_on_failure",
      "sending_queue",
    ]);
  });

  test("every line the person wrote stays, comments included, in its place", () => {
    expect(
      keepsEveryLine(OLD_DEFAULT, added.replace(/\[memory_limiter, /g, "[")),
    ).toBe(true);
    expect(added).toContain(
      "  # Stamps host.name, host.id and os.type: this is how OneUptime files the",
    );
    // The limiter, with the default's comment, before the person's first processor.
    expect(added.indexOf("  memory_limiter:")).toBeLessThan(
      added.indexOf("  # Stamps host.name"),
    );
    expect(added).toContain(
      "  # Refuses new data while the collector's memory is near its limit, so an",
    );
    // The exporter's limits go at its end, before the service.
    expect(added.indexOf("    sending_queue:")).toBeGreaterThan(
      added.indexOf("      x-oneuptime-token:"),
    );
    expect(added.indexOf("    sending_queue:")).toBeLessThan(
      added.indexOf("service:"),
    );
    expect(added).toContain(
      "      processors: [memory_limiter, resource_detection, batch]",
    );
  });

  test("nothing else of the config changes", () => {
    const before: Config = read(OLD_DEFAULT);
    const after: Config = read(added);

    expect(after["receivers"]).toEqual(before["receivers"]);
    expect(Object.keys(after)).toEqual(Object.keys(before));
    for (const pipeline of ["metrics", "logs"]) {
      expect(pipelinesOf(added)[pipeline]!["receivers"]).toEqual(
        pipelinesOf(OLD_DEFAULT)[pipeline]!["receivers"],
      );
      expect(pipelinesOf(added)[pipeline]!["exporters"]).toEqual(
        pipelinesOf(OLD_DEFAULT)[pipeline]!["exporters"],
      );
    }
  });

  test("the config with them added passes the check every save makes", () => {
    expect(HostCollectorConfigPolicy.check(added)).toEqual({
      isValid: true,
      problems: [],
    });
  });

  test("once added, nothing is flagged or offered again", () => {
    expect(checkMemoryBounds(added).state).toBe(MemoryBoundsState.Bounded);
    expect(addMemoryBounds(added)).toBeNull();
  });

  test("a config written with Windows line ends keeps them", () => {
    const windows: string | null = addMemoryBounds(
      OLD_DEFAULT.replace(/\n/g, "\r\n"),
    );

    expect(windows).toBe(added.replace(/\n/g, "\r\n"));
  });
});

describe("a config with some of the limits", () => {
  test("a limiter of the person's own, missing from a pipeline, is named there, and no second one added", () => {
    const config: string = OWN_LIMITS.replace(
      "      exporters: [otlp_http/oneuptime]\n",
      "      exporters: [otlp_http/oneuptime]\n    logs:\n      receivers: [host_metrics]\n      processors: [batch]\n      exporters: [otlp_http/oneuptime]\n",
    );

    expect(checkMemoryBounds(config)).toEqual({
      state: MemoryBoundsState.Unbounded,
      pipelines: ["logs"],
      exporters: [],
    });

    const added: string = addMemoryBounds(config) as string;

    expect(sectionOf(added, "processors")["memory_limiter"]).toEqual({
      check_interval: "2s",
      limit_mib: 128,
    });
    expect(Object.keys(sectionOf(added, "processors"))).toEqual([
      "memory_limiter",
      "batch",
    ]);
    expect(pipelinesOf(added)["logs"]!["processors"]).toEqual([
      "memory_limiter",
      "batch",
    ]);
    expect(added.split("\n").length).toBe(config.split("\n").length);
  });

  test("a bounded queue with no limiter gets only the limiter", () => {
    const config: string = OWN_LIMITS.replace(
      / {2}# Ours: these hosts are small.\n {2}memory_limiter:\n {4}check_interval: 2s\n {4}limit_mib: 128\n/,
      "",
    ).replace("[memory_limiter, batch]", "[batch]");
    const added: string = addMemoryBounds(config) as string;

    expect(checkMemoryBounds(config).exporters).toEqual([]);
    expect(sectionOf(added, "processors")["memory_limiter"]).toEqual(
      getDefaultMemoryLimiter(),
    );
    expect(sectionOf(added, "exporters")["otlp_http/oneuptime"]).toEqual(
      sectionOf(config, "exporters")["otlp_http/oneuptime"],
    );
  });

  test("a pipeline's processors written as a list below it, or not at all, get the limiter first", () => {
    const config: string = OLD_DEFAULT.replace(
      "    metrics:\n      receivers: [host_metrics]\n      processors: [resource_detection, batch]\n",
      "    metrics:\n      receivers: [host_metrics]\n      processors:\n        - resource_detection\n        - batch\n",
    ).replace(
      "    logs:\n      receivers: [journald]\n      processors: [resource_detection, batch]\n",
      "    logs:\n      receivers: [journald]\n",
    );
    const added: string = addMemoryBounds(config) as string;

    expect(pipelinesOf(added)["metrics"]!["processors"]).toEqual([
      "memory_limiter",
      "resource_detection",
      "batch",
    ]);
    expect(pipelinesOf(added)["logs"]!["processors"]).toEqual([
      "memory_limiter",
    ]);
    expect(added).toContain(
      "        - memory_limiter\n        - resource_detection\n",
    );
  });

  test("a config with no processors at all gets a section of them", () => {
    const config: string = `receivers:
  host_metrics:
    scrapers:
      cpu:

exporters:
  otlp_http/oneuptime:
    endpoint: \${env:ONEUPTIME_URL}/otlp
    headers:
      x-oneuptime-token: \${env:ONEUPTIME_INGESTION_KEY}
    sending_queue:
      sizer: bytes
      queue_size: 8388608

service:
  pipelines:
    metrics:
      receivers: [host_metrics]
      exporters: [otlp_http/oneuptime]
`;
    const added: string = addMemoryBounds(config) as string;

    expect(sectionOf(added, "processors")).toEqual({
      memory_limiter: getDefaultMemoryLimiter(),
    });
    expect(pipelinesOf(added)["metrics"]!["processors"]).toEqual([
      "memory_limiter",
    ]);
    expect(HostCollectorConfigPolicy.check(added).isValid).toBe(true);
  });

  test("a config indented four spaces is added to at its own indentation", () => {
    const config: string = OLD_DEFAULT.replace(/^( +)/gm, "$1$1");
    const added: string = addMemoryBounds(config) as string;

    expect(added).toContain(
      "\n    memory_limiter:\n      check_interval: 1s\n",
    );
    expect(added).toContain("\n        sending_queue:\n");
    expect(checkMemoryBounds(added).state).toBe(MemoryBoundsState.Bounded);
  });
});

describe("a config the limits are shown for, to copy, and never written into", () => {
  test.each([
    [
      "an exporter with a queue of its own",
      OLD_DEFAULT.replace(
        "      x-oneuptime-token: ${env:ONEUPTIME_INGESTION_KEY}\n",
        "      x-oneuptime-token: ${env:ONEUPTIME_INGESTION_KEY}\n    sending_queue:\n      queue_size: 5000\n",
      ),
    ],
    [
      "an exporter with retries of its own",
      OLD_DEFAULT.replace(
        "      x-oneuptime-token: ${env:ONEUPTIME_INGESTION_KEY}\n",
        "      x-oneuptime-token: ${env:ONEUPTIME_INGESTION_KEY}\n    retry_on_failure:\n      max_elapsed_time: 600s\n",
      ),
    ],
    [
      "an exporter written on one line",
      OLD_DEFAULT.replace(
        "  otlp_http/oneuptime:\n    endpoint: ${env:ONEUPTIME_URL}/otlp\n    headers:\n      x-oneuptime-token: ${env:ONEUPTIME_INGESTION_KEY}\n",
        "  otlp_http/oneuptime: { endpoint: '${env:ONEUPTIME_URL}/otlp' }\n",
      ),
    ],
    [
      "processors written on one line",
      OLD_DEFAULT.replace(
        /processors:\n {2}# Stamps[^\n]*\n[^\n]*\n {2}resource_detection:\n {4}detectors: \[system, env\]\n {2}batch:\n/,
        "processors: { resource_detection: { detectors: [system, env] }, batch: {} }\n",
      ),
    ],
    [
      "a config with a tab in it, which indents nothing",
      OLD_DEFAULT.replace("# OneUptime's default", "#\tOneUptime's default"),
    ],
  ])("%s", (_name: string, config: string) => {
    expect(checkMemoryBounds(config).state).toBe(MemoryBoundsState.Unbounded);
    expect(addMemoryBounds(config)).toBeNull();
  });
});
