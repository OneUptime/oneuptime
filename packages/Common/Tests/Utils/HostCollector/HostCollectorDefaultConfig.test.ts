import {
  ALL_HOST_FEATURES,
  HOST_COLLECTOR_DISK_EXCLUSION,
  HOST_COLLECTOR_EXCLUDED_DISK_DEVICES,
  HOST_COLLECTOR_EXCLUDED_FILESYSTEM_TYPES,
  HOST_COLLECTOR_EXCLUDED_INTERFACES,
  HOST_COLLECTOR_FILESYSTEM_EXCLUSION,
  HOST_COLLECTOR_NETWORK_EXCLUSION,
  HOST_COLLECTOR_MEMORY_LIMIT_MIB,
  HOST_COLLECTOR_MEMORY_SPIKE_LIMIT_MIB,
  HOST_COLLECTOR_PIPELINE_PROCESSORS,
  HOST_COLLECTOR_PROCESS_SERIES,
  HOST_COLLECTOR_SENDING_QUEUE_MIB,
  JOURNALD_SYSTEMD_EXIT_CODE_ATTRIBUTE,
  JOURNALD_SYSTEMD_EXIT_STATUS_ATTRIBUTE,
  JOURNALD_SYSTEMD_RESULT_ATTRIBUTE,
  JOURNALD_SYSTEMD_UNIT_ATTRIBUTE,
  HostCollectorHostFeatures,
  UNKNOWN_HOST_FEATURES,
  WINDOWS_DIRECTORY_CHANNELS,
  WINDOWS_SECURITY_LOG_EVENT_IDS,
  WINDOWS_SECURITY_LOG_QUERY,
  WINDOWS_SECURITY_LOG_RECEIVER_SETTINGS,
  WINDOWS_SECURITY_LOG_SIGN_IN_LOGON_TYPES,
  WINDOWS_SECURITY_TOOL_CHANNELS,
  getHostCollectorDefaultConfig,
  hostCollectorHostFeaturesFromText,
  hostCollectorHostFeaturesToText,
  readHostCollectorHostFeatures,
} from "../../../Utils/HostCollector/HostCollectorDefaultConfig";
import WindowsEventLogParser, {
  KEPT_LOGON_TYPES,
  NOISY_LOGON_TYPES,
  WINDOWS_PROVIDERS,
  getWindowsEventIds,
} from "../../../Utils/SecurityEvent/LogParsers/WindowsEventLogParser";
import {
  WindowsEventSpec,
  collectorOtlpBody,
  failedSignIn,
  processCreated,
  successfulSignIn,
  windowsEvent,
  xmlBody,
} from "../SecurityEvent/LogParsers/WindowsEventFixtures";
import { logLine } from "../SecurityEvent/LogParsers/LogParserFixtures";
import { JSDOM } from "jsdom";
import {
  HostMetricDefinition,
  getAllHostMetrics,
} from "../../../Types/Monitor/HostMetricCatalog";
import {
  HOST_COLLECTOR_EXPORTER_ENDPOINT,
  HOST_COLLECTOR_INGESTION_KEY_REFERENCE,
  HostCollectorOsType,
} from "../../../Types/HostCollector/HostCollector";
import yaml from "js-yaml";
import fs from "fs";
import path from "path";
import { describe, expect, test } from "@jest/globals";

/*
 * OneUptime's default config for each system: what a host runs when no
 * Collector Config applies to it, and what a new Collector Config starts
 * from. The Dashboard shows this module's text and the server sends its own
 * files, so the two are held equal here; that each file passes the rules
 * OneUptime holds configs to is the server's test (ou-ingest's
 * host_collector::policy). Every default must send only to the host's own
 * OneUptime with its own key, and on Linux read only what the host has - a
 * receiver that cannot start stops the collector.
 */

interface Pipeline {
  receivers: Array<string>;
  processors?: Array<string>;
  exporters: Array<string>;
}

interface ParsedConfig {
  receivers: Record<string, unknown>;
  processors: Record<string, unknown>;
  exporters: Record<string, Record<string, unknown>>;
  service: { pipelines: Record<string, Pipeline> };
}

function parse(text: string): ParsedConfig {
  return yaml.load(text, { schema: yaml.CORE_SCHEMA }) as ParsedConfig;
}

function processScraperOf(
  text: string,
): Record<string, Record<string, unknown>> {
  return (
    (parse(text).receivers["host_metrics"] as Record<string, unknown>)[
      "scrapers"
    ] as Record<string, Record<string, Record<string, unknown>>>
  )["process"]!;
}

const LINUX_FEATURE_SETS: Array<[string, HostCollectorHostFeatures]> = [
  ["nothing", { journald: false, systemd: false }],
  ["the journal", { journald: true, systemd: false }],
  ["systemd units", { journald: false, systemd: true }],
  ["both", { journald: true, systemd: true }],
];

function everyDefault(): Array<[string, string]> {
  return [
    ...LINUX_FEATURE_SETS.map(
      ([label, features]: [string, HostCollectorHostFeatures]): [
        string,
        string,
      ] => {
        return [
          `Linux with ${label}`,
          getHostCollectorDefaultConfig(HostCollectorOsType.Linux, features),
        ];
      },
    ),
    ["Windows", getHostCollectorDefaultConfig(HostCollectorOsType.Windows)],
    ["macOS", getHostCollectorDefaultConfig(HostCollectorOsType.MacOS)],
    ["any system", getHostCollectorDefaultConfig(HostCollectorOsType.Any)],
  ];
}

// The files the server sends, in the order of everyDefault.
const SERVER_DEFAULTS_FOLDER: string = path.join(
  __dirname,
  "../../../../../rust/crates/ou-ingest/src/host_collector/defaults",
);
const SERVER_DEFAULTS: Array<string> = [
  "linux.yaml",
  "linux-journald.yaml",
  "linux-systemd.yaml",
  "linux-journald-systemd.yaml",
  "windows.yaml",
  "darwin.yaml",
  "any.yaml",
];

describe("every default config", () => {
  // UPDATE_HOST_COLLECTOR_DEFAULTS=true writes the files after a change.
  test("is the file the server sends, byte for byte", () => {
    const shown: Array<[string, string]> = everyDefault();
    expect(fs.readdirSync(SERVER_DEFAULTS_FOLDER).sort()).toEqual(
      [...SERVER_DEFAULTS].sort(),
    );
    expect(shown.length).toBe(SERVER_DEFAULTS.length);

    SERVER_DEFAULTS.forEach((name: string, index: number) => {
      const file: string = path.join(SERVER_DEFAULTS_FOLDER, name);
      const text: string = shown[index]![1];

      if (process.env["UPDATE_HOST_COLLECTOR_DEFAULTS"] === "true") {
        fs.writeFileSync(file, text);
      }

      expect([name, fs.readFileSync(file, "utf8")]).toEqual([name, text]);
    });
  });

  test.each(everyDefault())(
    "%s sends every pipeline to this OneUptime only, with the host's own key",
    (_label: string, text: string) => {
      const config: ParsedConfig = parse(text);

      expect(Object.keys(config.exporters)).toEqual(["otlp_http/oneuptime"]);
      const exporter: Record<string, unknown> =
        config.exporters["otlp_http/oneuptime"]!;
      expect(exporter["endpoint"]).toBe(HOST_COLLECTOR_EXPORTER_ENDPOINT);
      expect(exporter["headers"]).toEqual({
        "x-oneuptime-token": HOST_COLLECTOR_INGESTION_KEY_REFERENCE,
      });
      // Nothing else of the exporter points anywhere: only how it retries.
      expect(Object.keys(exporter).sort()).toEqual([
        "endpoint",
        "headers",
        "retry_on_failure",
        "sending_queue",
      ]);

      for (const pipeline of Object.values(config.service.pipelines)) {
        expect(pipeline.exporters).toEqual(["otlp_http/oneuptime"]);
        /*
         * The memory limit first (#12446); host.name, host.id and os.type
         * file everything under the host; on a cloud VM, the cloud step
         * then stamps which instance it is (#11013).
         */
        expect(pipeline.processors).toEqual([
          "memory_limiter",
          "resource_detection",
          "resource_detection/cloud",
          "batch",
        ]);
      }
    },
  );

  /*
   * WHAT AN UNREACHABLE ONEUPTIME COSTS A HOST (#12446). The default ran
   * with no memory_limiter and the exporter's own defaults - 1,000 requests
   * queued per pipeline, each retried for five minutes - so a host whose
   * OneUptime was down or slow kept everything it could not send in
   * memory, hundreds of megabytes on a busy host, with nothing to stop it.
   */
  test.each(everyDefault())(
    "%s refuses data at a memory limit, before any other step spends work on it",
    (_label: string, text: string) => {
      const config: ParsedConfig = parse(text);

      expect(config.processors["memory_limiter"]).toEqual({
        check_interval: "1s",
        limit_mib: HOST_COLLECTOR_MEMORY_LIMIT_MIB,
        spike_limit_mib: HOST_COLLECTOR_MEMORY_SPIKE_LIMIT_MIB,
      });

      for (const pipeline of Object.values(config.service.pipelines)) {
        expect(pipeline.processors?.[0]).toBe("memory_limiter");
      }
    },
  );

  /*
   * Counted in bytes, not requests: a request carries up to 5 seconds of a
   * host's lines, so 256 requests of a busy journal held more than the old
   * 1,000 of 200 ms each.
   */
  test.each(everyDefault())(
    "%s holds at most 32 MiB per signal while OneUptime is away, and gives a request up after two minutes",
    (_label: string, text: string) => {
      const exporter: Record<string, unknown> =
        parse(text).exporters["otlp_http/oneuptime"]!;

      expect(HOST_COLLECTOR_SENDING_QUEUE_MIB).toBe(32);
      expect(exporter["sending_queue"]).toEqual({
        enabled: true,
        num_consumers: 4,
        sizer: "bytes",
        queue_size: 32 * 1024 * 1024,
      });
      expect(exporter["retry_on_failure"]).toEqual({
        enabled: true,
        initial_interval: "5s",
        max_interval: "30s",
        max_elapsed_time: "120s",
      });
    },
  );

  /*
   * A request every 5 seconds rather than every 200 ms, the processor's own
   * default - and never half a scrape: OneUptime reads a host's fullest
   * disk and failed systemd units from each request whole
   * (HostReadingsScan), so send_batch_max_size, which splits one, stays out.
   */
  test.each(everyDefault())(
    "%s sends a request every 5 seconds, or at 1,024 readings or lines, and never splits a scrape",
    (_label: string, text: string) => {
      const batch: Record<string, unknown> = parse(text).processors[
        "batch"
      ] as Record<string, unknown>;

      expect(batch).toEqual({ timeout: "5s", send_batch_size: 1024 });
      expect(batch).not.toHaveProperty("send_batch_max_size");
    },
  );

  test("the limiter refuses data well above what a busy host holds, and above both signals' full queues", () => {
    // limit_mib - spike_limit_mib is where the limiter starts refusing.
    const softLimitMib: number =
      HOST_COLLECTOR_MEMORY_LIMIT_MIB - HOST_COLLECTOR_MEMORY_SPIKE_LIMIT_MIB;

    expect(HOST_COLLECTOR_MEMORY_LIMIT_MIB).toBe(256);
    expect(HOST_COLLECTOR_MEMORY_SPIKE_LIMIT_MIB).toBe(64);
    // A busy host's collector keeps its heap under 100 MiB.
    expect(softLimitMib).toBeGreaterThanOrEqual(128);
    // Metrics and logs each queue up to their bytes, which take more than that in memory.
    expect(softLimitMib).toBeGreaterThan(2 * HOST_COLLECTOR_SENDING_QUEUE_MIB);
    expect(HOST_COLLECTOR_PIPELINE_PROCESSORS[0]).toBe("memory_limiter");
    expect(
      HOST_COLLECTOR_PIPELINE_PROCESSORS[
        HOST_COLLECTOR_PIPELINE_PROCESSORS.length - 1
      ],
    ).toBe("batch");
  });

  /*
   * THE CLOUD VM A HOST IS (#11013). OneUptime links a host to the VM its
   * cloud connection lists by the provider, account, Region and instance
   * ID the cloud's own detectors stamp. They run in a step of their own,
   * after the host's: each keeps the name the system detector stamps
   * (host.name off), so a host on a cloud keeps its page, and off a cloud
   * each finds no metadata service and stamps nothing.
   */
  test.each(everyDefault())(
    "%s asks the EC2, Google Cloud and Azure metadata services, keeping the host's name",
    (_label: string, text: string) => {
      const config: ParsedConfig = parse(text);
      const cloud: Record<string, unknown> = config.processors[
        "resource_detection/cloud"
      ] as Record<string, unknown>;

      expect(cloud["detectors"]).toEqual(["ec2", "gcp", "azure"]);

      for (const detector of ["ec2", "gcp", "azure"]) {
        expect({ detector, settings: cloud[detector] }).toEqual({
          detector,
          settings: {
            resource_attributes: { "host.name": { enabled: false } },
          },
        });
      }

      // The host's own step still names it from the system, first.
      expect(
        (config.processors["resource_detection"] as Record<string, unknown>)[
          "detectors"
        ],
      ).toEqual(["system", "env"]);
      // No step asks a cloud's API for the VM's tags, which needs credentials.
      expect(text).not.toMatch(/^\s*tags:/m);
    },
  );

  test.each(everyDefault())(
    "%s holds no key, no address and no file of its own",
    (_label: string, text: string) => {
      expect(text).not.toMatch(/https?:\/\//);
      expect(text).not.toContain("${file:");
      expect(text).not.toContain("_file:");
    },
  );

  test("each system's default reads host metrics", () => {
    for (const [, text] of everyDefault()) {
      const config: ParsedConfig = parse(text);
      expect(config.service.pipelines["metrics"]?.receivers).toContain(
        "host_metrics",
      );
    }
  });

  /*
   * The `system` scraper reports system.uptime: when the host last started
   * (its page's "Up 12 days", HostReadingsScan's bootedAt) and the Host
   * Restarted alert. The readings the Hosts list and Needs attention show -
   * CPU, memory, swap (paging), filesystems and inodes, load - come from the
   * scrapers beside it, so none of them may go.
   */
  test.each(everyDefault())(
    "%s reads how long the host has been up, and every reading the Hosts list shows",
    (_label: string, text: string) => {
      const config: ParsedConfig = parse(text);
      const scrapers: Record<string, unknown> = (
        config.receivers["host_metrics"] as Record<string, unknown>
      )["scrapers"] as Record<string, unknown>;

      for (const scraper of [
        "cpu",
        "memory",
        "filesystem",
        "load",
        "paging",
        "processes",
        "system",
      ]) {
        expect(Object.keys(scrapers)).toContain(scraper);
      }
      // system.uptime is on by default: the scraper needs no settings.
      expect(scrapers["system"]).toBeNull();
    },
  );

  /*
   * Read-only images (snap packages on Ubuntu, CDs, DVDs and ISO images) and
   * macOS's /dev are 100% used for as long as they are mounted. The default
   * used to measure them, so High Filesystem Usage fired on every Ubuntu host
   * with a snap and on every Mac, and never recovered.
   */
  test.each(everyDefault())(
    "%s leaves the file systems that are full by design out of the filesystem scraper",
    (_label: string, text: string) => {
      const config: ParsedConfig = parse(text);
      const filesystem: Record<string, unknown> = (
        (config.receivers["host_metrics"] as Record<string, unknown>)[
          "scrapers"
        ] as Record<string, Record<string, unknown>>
      )["filesystem"]!;

      expect(filesystem["exclude_fs_types"]).toEqual({
        fs_types: [...HOST_COLLECTOR_EXCLUDED_FILESYSTEM_TYPES],
        match_type: "strict",
      });
      /*
       * An exclusion, not an allowlist: every other file system the scraper
       * reports (ext4, XFS, APFS, NTFS, ReFS, ...) is still measured.
       */
      expect(Object.keys(filesystem).sort()).toEqual([
        "exclude_fs_types",
        "metrics",
      ]);
      // The template still reads the utilization of every other mount.
      expect(filesystem["metrics"]).toEqual({
        "system.filesystem.utilization": { enabled: true },
      });
    },
  );

  /*
   * What is sent of each process (#12447): only what the Processes list, a
   * process's page and the Host metric catalog read. Its CPU in seconds, its
   * share of the host's memory, its whole command line and its executable's
   * path were four of a Linux process's nine readings a scrape and most of
   * each reading's bytes, and nothing read them.
   */
  test.each(everyDefault())(
    "%s sends each process's series OneUptime reads, and not its CPU seconds, memory share, command line or path",
    (_label: string, text: string) => {
      const scraper: Record<string, Record<string, unknown>> = processScraperOf(
        text,
      );

      expect(scraper["metrics"]).toEqual({
        "process.cpu.utilization": { enabled: true },
        "process.cpu.time": { enabled: false },
      });
      expect(scraper["resource_attributes"]).toEqual({
        "process.command_line": { enabled: false },
        "process.executable.path": { enabled: false },
      });
      // A process it cannot read all of is still reported, quietly.
      expect(Object.keys(scraper).sort()).toEqual([
        "metrics",
        "mute_process_exe_error",
        "mute_process_io_error",
        "mute_process_name_error",
        "mute_process_user_error",
        "resource_attributes",
      ]);
      // As the Hosts guide and the docs hand it out, comments and all.
      expect(text).toContain(
        `        mute_process_user_error: true\n${HOST_COLLECTOR_PROCESS_SERIES}\n`,
      );
    },
  );

  /*
   * The pages read CPU, resident and virtual memory and disk I/O, and the
   * process's pid, executable name, command and owner; a host monitor can
   * read any process series in the catalog. The scraper sends all of them
   * but CPU utilization unless told not to, so none may be turned off.
   */
  test.each(everyDefault())(
    "%s still sends every process series and attribute the pages and the Host metric catalog read",
    (_label: string, text: string) => {
      const scraper: Record<string, Record<string, unknown>> = processScraperOf(
        text,
      );
      // On unless a config turns them off (processscraper/metadata.yaml).
      const onByDefault: Array<string> = [
        "process.cpu.time",
        "process.memory.usage",
        "process.memory.virtual",
        "process.disk.io",
      ];
      const sent: (metric: string) => boolean = (metric: string): boolean => {
        const setting: { enabled?: boolean } | undefined = (
          scraper["metrics"] as Record<string, { enabled?: boolean }>
        )[metric];
        return setting?.enabled ?? onByDefault.includes(metric);
      };

      const catalogued: Array<string> = getAllHostMetrics()
        .map((metric: HostMetricDefinition): string => {
          return metric.metricName;
        })
        .filter((name: string): boolean => {
          return name.startsWith("process.");
        });
      expect(catalogued).toContain("process.cpu.utilization");

      for (const metric of [
        ...catalogued,
        "process.cpu.utilization",
        "process.memory.usage",
        "process.memory.virtual",
        "process.disk.io",
      ]) {
        expect([metric, sent(metric)]).toEqual([metric, true]);
      }
      for (const attribute of [
        "process.pid",
        "process.executable.name",
        "process.command",
        "process.owner",
      ]) {
        expect(scraper["resource_attributes"]).not.toHaveProperty([attribute]);
      }
    },
  );
});

describe("the file systems every default leaves out", () => {
  test.each([
    ["snap packages on Linux", "squashfs"],
    ["CDs and ISO images on Linux, cloud-init config drives", "iso9660"],
    ["DVDs on Linux and macOS", "udf"],
    ["read-only EROFS images", "erofs"],
    ["/dev on macOS", "devfs"],
    ["the automounter's maps, which macOS lists", "autofs"],
    ["CDs and ISO images on macOS", "cd9660"],
    ["CDs on Windows", "CDFS"],
    ["DVDs on Windows", "UDF"],
  ])("%s (%s)", (_what: string, fsType: string) => {
    expect(HOST_COLLECTOR_EXCLUDED_FILESYSTEM_TYPES).toContain(fsType);
  });

  test("are only those: a file system that holds data is always measured", () => {
    expect([...HOST_COLLECTOR_EXCLUDED_FILESYSTEM_TYPES].sort()).toEqual(
      [
        "autofs",
        "cd9660",
        "CDFS",
        "devfs",
        "erofs",
        "iso9660",
        "squashfs",
        "udf",
        "UDF",
      ].sort(),
    );
    for (const holdsData of [
      "ext4",
      "xfs",
      "btrfs",
      "zfs",
      "vfat",
      "apfs",
      "hfs",
      "NTFS",
      "ReFS",
      "FAT32",
      "nfs",
    ]) {
      expect(HOST_COLLECTOR_EXCLUDED_FILESYSTEM_TYPES).not.toContain(holdsData);
    }
  });

  test("the block every config carries is valid YAML with the exclusion, comments aside", () => {
    const parsed: Record<string, unknown> = yaml.load(
      `filesystem:\n${HOST_COLLECTOR_FILESYSTEM_EXCLUSION}`,
      { schema: yaml.CORE_SCHEMA },
    ) as Record<string, unknown>;

    expect(parsed).toEqual({
      filesystem: {
        exclude_fs_types: {
          fs_types: [...HOST_COLLECTOR_EXCLUDED_FILESYSTEM_TYPES],
          match_type: "strict",
        },
      },
    });
  });
});

/*
 * THE INTERFACES AND DISKS EVERY DEFAULT LEAVES OUT (#12453).
 *
 * The host gives each container, pod and VM an interface of its own,
 * renamed when it restarts: 8 data points a scrape each, and traffic the
 * host's own interface counts again. Every snap package on Ubuntu is a loop
 * device, 11 data points a scrape each. The patterns are matched as the
 * collector matches them (Go's RE2): these use nothing JavaScript reads
 * differently.
 */
describe("the interfaces and disks every default leaves out", () => {
  function excluded(patterns: ReadonlyArray<string>, name: string): boolean {
    return patterns.some((pattern: string): boolean => {
      return new RegExp(pattern).test(name);
    });
  }

  test.each([
    ["loopback", "lo"],
    ["loopback on macOS", "lo0"],
    ["a Docker container's veth", "veth3f2a1b9"],
    ["Docker's bridge", "docker0"],
    ["Docker Swarm's bridge", "docker_gwbridge"],
    ["a Docker network's bridge", "br-4c9d2e1f0a7b"],
    ["Podman's bridge", "podman0"],
    ["Podman 3's bridge", "cni-podman0"],
    ["the bridge CNI's bridge", "cni0"],
    ["kubenet's bridge", "cbr0"],
    ["a Calico pod's veth", "cali8e0b2d9f3a1"],
    ["Calico's IP-in-IP tunnel", "tunl0"],
    ["Calico's VXLAN tunnel", "vxlan.calico"],
    ["flannel's VXLAN device", "flannel.1"],
    ["an EKS pod's veth (AWS VPC CNI)", "eni5a1c3e7b9d2"],
    ["an AKS pod's veth (Azure CNI)", "azv0f9e8d7c6b5"],
    ["a GKE kubenet pod's veth", "gke2c4e6a8b0d1"],
    ["a Cilium pod's veth (GKE Dataplane V2 too)", "lxc9d8e7f6a5b4"],
    ["Cilium's own devices", "cilium_host"],
    ["an OVN-Kubernetes pod's veth (OpenShift)", "3f2a1b9c8d7e6f5"],
    ["OVN-Kubernetes' management port", "ovn-k8s-mp0"],
    ["Open vSwitch's datapath", "ovs-system"],
    ["a Geneve tunnel", "genev_sys_6081"],
    ["kube-proxy's IPVS device", "kube-ipvs0"],
    ["kube-router's bridge", "kube-bridge"],
    ["Weave Net's bridge", "weave"],
    ["libvirt's bridge", "virbr0"],
    ["a libvirt VM's tap", "vnet3"],
    ["a KVM VM's tap (Proxmox)", "tap100i0"],
  ])("leaves out %s (%s)", (_what: string, name: string) => {
    expect(excluded(HOST_COLLECTOR_EXCLUDED_INTERFACES, name)).toBe(true);
  });

  test.each([
    ["eth0"],
    ["ens5"],
    ["enp0s31f6"],
    ["eno1"],
    ["enX0"],
    ["en0"],
    ["wlan0"],
    ["wlp2s0"],
    ["bond0"],
    ["eth0.100"],
    ["ib0"],
    ["tun0"],
    ["wg0"],
    ["tailscale0"],
    ["vmbr0"],
    ["Ethernet"],
    ["Wi-Fi"],
    ["vEthernet (External)"],
    ["Loopback Pseudo-Interface 1"],
    // Hex, but not an OVN-Kubernetes veth's 15 digits.
    ["3f2a1b9c8d7e6f"],
    ["3f2a1b9c8d7e6f5a"],
    // Starts like lo, but is not loopback.
    ["lowpan0"],
  ])("measures %s", (name: string) => {
    expect(excluded(HOST_COLLECTOR_EXCLUDED_INTERFACES, name)).toBe(false);
  });

  test.each([["loop0"], ["loop17"], ["ram0"], ["zram0"]])(
    "leaves out the disk %s",
    (device: string) => {
      expect(excluded(HOST_COLLECTOR_EXCLUDED_DISK_DEVICES, device)).toBe(true);
    },
  );

  test.each([
    ["sda"],
    ["sda1"],
    ["nvme0n1"],
    ["nvme0n1p2"],
    ["vda"],
    ["xvda"],
    ["dm-0"],
    ["md0"],
    ["disk0"],
    ["C:"],
    ["loopback"],
  ])("measures the disk %s", (device: string) => {
    expect(excluded(HOST_COLLECTOR_EXCLUDED_DISK_DEVICES, device)).toBe(false);
  });

  test.each(everyDefault())(
    "%s leaves them out of the network and disk scrapers",
    (_label: string, text: string) => {
      const scrapers: Record<string, Record<string, unknown>> = (
        parse(text).receivers["host_metrics"] as Record<string, unknown>
      )["scrapers"] as Record<string, Record<string, unknown>>;

      expect(scrapers["network"]).toEqual({
        exclude: {
          interfaces: [...HOST_COLLECTOR_EXCLUDED_INTERFACES],
          match_type: "regexp",
        },
      });
      expect(scrapers["disk"]).toEqual({
        exclude: {
          devices: [...HOST_COLLECTOR_EXCLUDED_DISK_DEVICES],
          match_type: "regexp",
        },
      });
      // As the Hosts guide and the docs hand them out, comments and all.
      expect(text).toContain(
        `      network:\n${HOST_COLLECTOR_NETWORK_EXCLUSION}\n`,
      );
      expect(text).toContain(`      disk:\n${HOST_COLLECTOR_DISK_EXCLUSION}\n`);
    },
  );

  /*
   * The InfrastructureAgent leaves out the same interfaces. It is Rust, so it
   * holds the two patterns as one of its own; this holds them equal.
   */
  test("the InfrastructureAgent leaves out the same interfaces", () => {
    const source: string = fs.readFileSync(
      path.join(__dirname, "../../../../../rust/crates/ou-agent/src/host.rs"),
      "utf8",
    );

    expect(
      source.match(/VIRTUAL_INTERFACE_PATTERN: &str = r"([^"]+)";/)?.[1],
    ).toBe(HOST_COLLECTOR_EXCLUDED_INTERFACES.join("|"));
  });

  // So does the Kubernetes agent's node collector, when its hostmetrics is on.
  test("the Kubernetes agent's node collector leaves out the same interfaces and disks", () => {
    const template: string = fs.readFileSync(
      path.join(
        __dirname,
        "../../../../../HelmChart/Public/kubernetes-agent/templates/configmap-daemonset.yaml",
      ),
      "utf8",
    );

    expect(template).toContain(
      [
        "          network:",
        "            exclude:",
        "              interfaces:",
        ...HOST_COLLECTOR_EXCLUDED_INTERFACES.map((pattern: string): string => {
          return `                - "${pattern}"`;
        }),
        "              match_type: regexp",
      ].join("\n"),
    );
    expect(template).toContain(
      [
        "          disk:",
        "            exclude:",
        `              devices: [${HOST_COLLECTOR_EXCLUDED_DISK_DEVICES.map(
          (pattern: string): string => {
            return `"${pattern}"`;
          },
        ).join(", ")}]`,
        "              match_type: regexp",
      ].join("\n"),
    );
  });
});

/*
 * THE JOURNAL, FILED UNDER ITS UNITS (#9748).
 *
 * journalctl hands each entry over as a map of its fields, and the journal
 * arrived whole: every row of a host's Logs was JSON, no row said which unit
 * wrote it, and a failed unit's page could not say why it failed. The
 * default's journald receiver now sends each entry as its message, at its
 * level, filed under the unit it is about, with systemd's own result and
 * exit status where systemd said them - and nothing else of the entry.
 *
 * What the operators DO is proven on the collector itself: CI validates the
 * default (Tests/Ops/validate-collector-configs.sh), and
 * Tests/Ops/host-collector-journal-behaviour.sh feeds them journal
 * entries and reads what comes out. Here: what they are.
 */
interface StanzaOperator {
  type: string;
  if?: string;
  from?: string;
  to?: string;
  parse_from?: string;
  preset?: string;
  overwrite_text?: boolean;
  mapping?: Record<string, string>;
  fields?: Array<string>;
  on_error?: string;
}

function journaldReceiver(): Record<string, unknown> {
  return parse(
    getHostCollectorDefaultConfig(HostCollectorOsType.Linux, ALL_HOST_FEATURES),
  ).receivers["journald"] as Record<string, unknown>;
}

function journaldOperators(): Array<StanzaOperator> {
  return journaldReceiver()["operators"] as Array<StanzaOperator>;
}

function moveTo(attribute: string): StanzaOperator | undefined {
  return journaldOperators().find((operator: StanzaOperator): boolean => {
    return (
      operator.type === "move" && operator.to === `attributes["${attribute}"]`
    );
  });
}

describe("the journal on a Linux host", () => {
  test("reads info and above, a line with a control character as text, and never a line past journalctl's 4096 bytes", () => {
    const receiver: Record<string, unknown> = journaldReceiver();

    expect(receiver["priority"]).toBe("info");
    expect(receiver["convert_message_bytes"]).toBe(true);
    // `all` would send lines of any length: left at its default, false.
    expect(receiver["all"]).toBeUndefined();
  });

  test("files each line under the unit it is about: systemd's own lines under the unit they name", () => {
    const operators: Array<StanzaOperator> = journaldOperators();
    const fromSystemd: StanzaOperator | undefined = operators.find(
      (operator: StanzaOperator): boolean => {
        return operator.from === "body.UNIT";
      },
    );
    const fromWriter: StanzaOperator | undefined = operators.find(
      (operator: StanzaOperator): boolean => {
        return operator.from === "body._SYSTEMD_UNIT";
      },
    );

    expect(JOURNALD_SYSTEMD_UNIT_ATTRIBUTE).toBe("systemd.unit.name");
    // Only PID 1 names another unit: any process can write a UNIT field.
    expect(fromSystemd?.if).toBe('body._PID == "1" and body.UNIT != nil');
    expect(fromSystemd?.to).toBe('attributes["systemd.unit.name"]');
    // Else the unit that wrote it, and never over the unit systemd named.
    expect(fromWriter?.if).toBe(
      'attributes["systemd.unit.name"] == nil and body._SYSTEMD_UNIT != nil',
    );
    expect(operators.indexOf(fromSystemd!)).toBeLessThan(
      operators.indexOf(fromWriter!),
    );
  });

  test("keeps why a unit failed, as systemd says it, from systemd's own lines only", () => {
    for (const [field, attribute] of [
      ["UNIT_RESULT", JOURNALD_SYSTEMD_RESULT_ATTRIBUTE],
      ["EXIT_CODE", JOURNALD_SYSTEMD_EXIT_CODE_ATTRIBUTE],
      ["EXIT_STATUS", JOURNALD_SYSTEMD_EXIT_STATUS_ATTRIBUTE],
    ] as Array<[string, string]>) {
      const operator: StanzaOperator | undefined = moveTo(attribute);

      expect(operator?.from).toBe(`body.${field}`);
      expect(operator?.if).toBe(`body._PID == "1" and body.${field} != nil`);
    }

    expect([
      JOURNALD_SYSTEMD_RESULT_ATTRIBUTE,
      JOURNALD_SYSTEMD_EXIT_CODE_ATTRIBUTE,
      JOURNALD_SYSTEMD_EXIT_STATUS_ATTRIBUTE,
    ]).toEqual([
      "systemd.unit.result",
      "systemd.unit.exit_code",
      "systemd.unit.exit_status",
    ]);
  });

  test("says who wrote it, after every rule that reads its PID", () => {
    const operators: Array<StanzaOperator> = journaldOperators();
    const pid: StanzaOperator | undefined = operators.find(
      (operator: StanzaOperator): boolean => {
        return operator.to === 'attributes["process.pid"]';
      },
    );

    expect(moveTo("syslog.identifier")?.from).toBe("body.SYSLOG_IDENTIFIER");
    expect(pid?.from).toBe("body._PID");

    for (const operator of operators) {
      if (operator !== pid && (operator.if || "").includes("body._PID")) {
        expect(operators.indexOf(operator)).toBeLessThan(
          operators.indexOf(pid!),
        );
      }
    }
  });

  test("sets each line's severity from its syslog priority, every level of it", () => {
    const severity: StanzaOperator | undefined = journaldOperators().find(
      (operator: StanzaOperator): boolean => {
        return operator.type === "severity_parser";
      },
    );

    expect(severity?.parse_from).toBe("body.PRIORITY");
    // Only the journal's own levels, never a guess from a word.
    expect(severity?.preset).toBe("none");
    expect(severity?.overwrite_text).toBe(true);
    // syslog's eight levels, as OpenTelemetry's logs data model maps them.
    expect(severity?.mapping).toEqual({
      fatal: "0",
      error3: "1",
      error2: "2",
      error: "3",
      warn: "4",
      info2: "5",
      info: "6",
      debug: "7",
    });
  });

  test("sends the message as the line, and nothing else of the entry: no command line, no user, no cursor", () => {
    const operators: Array<StanzaOperator> = journaldOperators();
    const last: Array<StanzaOperator> = operators.slice(-2);

    expect(last[0]).toEqual({ type: "retain", fields: ["body.MESSAGE"] });
    expect(last[1]).toEqual({
      type: "move",
      from: "body.MESSAGE",
      to: "body",
      on_error: "send_quiet",
    });

    // Nothing moves a field that could hold a secret out of the body first.
    for (const operator of operators) {
      expect(operator.from || "").not.toMatch(
        /_CMDLINE|_EXE|_COMM|_UID|_GID|_CAP_EFFECTIVE|__CURSOR|_BOOT_ID|_MACHINE_ID/,
      );
    }
  });
});

describe("Linux reads what the host has", () => {
  test("the journal only where the installer found journalctl and a journal", () => {
    const withJournal: ParsedConfig = parse(
      getHostCollectorDefaultConfig(HostCollectorOsType.Linux, {
        journald: true,
        systemd: false,
      }),
    );
    const without: ParsedConfig = parse(
      getHostCollectorDefaultConfig(HostCollectorOsType.Linux, {
        journald: false,
        systemd: false,
      }),
    );

    expect(Object.keys(withJournal.receivers)).toContain("journald");
    expect(withJournal.service.pipelines["logs"]?.receivers).toEqual([
      "journald",
    ]);

    expect(Object.keys(without.receivers)).not.toContain("journald");
    expect(without.service.pipelines["logs"]).toBeUndefined();
  });

  test("systemd units only where the installer found the system bus", () => {
    const withUnits: ParsedConfig = parse(
      getHostCollectorDefaultConfig(HostCollectorOsType.Linux, {
        journald: false,
        systemd: true,
      }),
    );
    const without: ParsedConfig = parse(
      getHostCollectorDefaultConfig(HostCollectorOsType.Linux, {
        journald: false,
        systemd: false,
      }),
    );

    expect(withUnits.service.pipelines["metrics"]?.receivers).toEqual([
      "host_metrics",
      "systemd",
    ]);
    expect(without.service.pipelines["metrics"]?.receivers).toEqual([
      "host_metrics",
    ]);
    expect(Object.keys(without.receivers)).not.toContain("systemd");
  });

  test("a new Collector Config for Linux starts from everything; a host OneUptime knows nothing about reads host metrics only", () => {
    expect(getHostCollectorDefaultConfig(HostCollectorOsType.Linux)).toBe(
      getHostCollectorDefaultConfig(
        HostCollectorOsType.Linux,
        ALL_HOST_FEATURES,
      ),
    );
    expect(UNKNOWN_HOST_FEATURES).toEqual({ journald: false, systemd: false });
    expect(
      Object.keys(
        parse(
          getHostCollectorDefaultConfig(
            HostCollectorOsType.Linux,
            UNKNOWN_HOST_FEATURES,
          ),
        ).receivers,
      ),
    ).toEqual(["host_metrics"]);
  });
});

describe("Windows and macOS", () => {
  test("Windows reads the System, Application and Security logs, the security tools' and the directory's logs, its services and the directory's counters", () => {
    const config: ParsedConfig = parse(
      getHostCollectorDefaultConfig(HostCollectorOsType.Windows),
    );

    expect(Object.keys(config.receivers).sort()).toEqual([
      "host_metrics",
      "windows_event_log/application",
      "windows_event_log/defender",
      "windows_event_log/dfs_replication",
      "windows_event_log/directory_service",
      "windows_event_log/dns_server",
      "windows_event_log/powershell",
      "windows_event_log/security",
      "windows_event_log/sysmon",
      "windows_event_log/system",
      "windows_perf_counters/active_directory",
      "windows_service",
    ]);
    expect(config.service.pipelines["metrics"]?.receivers).toEqual([
      "host_metrics",
      "windows_service",
      "windows_perf_counters/active_directory",
    ]);
    expect(config.service.pipelines["logs"]?.receivers).toEqual([
      "windows_event_log/system",
      "windows_event_log/application",
      "windows_event_log/security",
      "windows_event_log/sysmon",
      "windows_event_log/defender",
      "windows_event_log/powershell",
      "windows_event_log/directory_service",
      "windows_event_log/dfs_replication",
      "windows_event_log/dns_server",
    ]);
  });

  /*
   * Sysmon, Defender and PowerShell's own logs are where an attack on a
   * Windows host shows (process launches, a disabled antivirus, encoded
   * commands), but a host may have none of them: a channel that does not
   * exist stops the whole collector unless the receiver ignores it, so each
   * of them does - and the three always-there logs never do, so a broken
   * Security log still says so.
   */
  test("Sysmon, Defender and PowerShell are read where the host has them, without stopping the collector where it has not", () => {
    const config: ParsedConfig = parse(
      getHostCollectorDefaultConfig(HostCollectorOsType.Windows),
    );

    expect(config.receivers["windows_event_log/sysmon"]).toEqual({
      channel: "Microsoft-Windows-Sysmon/Operational",
      start_at: "end",
      ignore_channel_errors: true,
    });
    expect(config.receivers["windows_event_log/defender"]).toEqual({
      channel: "Microsoft-Windows-Windows Defender/Operational",
      start_at: "end",
      ignore_channel_errors: true,
    });
    expect(config.receivers["windows_event_log/powershell"]).toEqual({
      channel: "Microsoft-Windows-PowerShell/Operational",
      start_at: "end",
      ignore_channel_errors: true,
    });

    for (const always of ["system", "application", "security"]) {
      expect(
        config.receivers[`windows_event_log/${always}`] as Record<
          string,
          unknown
        >,
      ).not.toHaveProperty("ignore_channel_errors");
    }

    // The same names the parser reads them by (WindowsEventLogParser).
    expect(
      WINDOWS_SECURITY_TOOL_CHANNELS.map(
        (tool: { channel: string }): string => {
          return tool.channel.split("/")[0]!;
        },
      ),
    ).toEqual([
      WINDOWS_PROVIDERS.sysmon,
      WINDOWS_PROVIDERS.defender,
      WINDOWS_PROVIDERS.powerShell,
    ]);
  });

  test("macOS reads the install and Wi-Fi logs", () => {
    const config: ParsedConfig = parse(
      getHostCollectorDefaultConfig(HostCollectorOsType.MacOS),
    );

    expect(config.receivers["file_log/system"]).toEqual({
      include: ["/var/log/install.log", "/var/log/wifi.log"],
      start_at: "end",
    });
  });

  test("a host whose system is not known gets what every system can run", () => {
    expect(getHostCollectorDefaultConfig(null)).toBe(
      getHostCollectorDefaultConfig(HostCollectorOsType.Any),
    );
    expect(getHostCollectorDefaultConfig(undefined)).toBe(
      getHostCollectorDefaultConfig(HostCollectorOsType.Any),
    );
    expect(
      Object.keys(
        parse(getHostCollectorDefaultConfig(HostCollectorOsType.Any)).receivers,
      ),
    ).toEqual(["host_metrics"]);
  });
});

const xmlWindow: JSDOM["window"] = new JSDOM("").window;

function readXml(xml: string): Document {
  return new xmlWindow.DOMParser().parseFromString(xml, "text/xml");
}

function selectsOf(query: string): Array<string> {
  return Array.from(readXml(query).getElementsByTagName("Select")).map(
    (select: Element): string => {
      return select.textContent || "";
    },
  );
}

/*
 * Whether a query selects an event: any of its Selects, evaluated over the
 * event's XML as Windows renders it. Windows reads names without their
 * namespace, and jsdom's XPath matches an attribute's name only in lowercase,
 * so the event is read without its namespace and with its attributes' names
 * lowercased; the query's own names are held to Windows' spelling apart.
 */
function selectsEvent(query: string, eventXml: string): boolean {
  const event: Document = readXml(
    eventXml
      .replace(
        " xmlns='http://schemas.microsoft.com/win/2004/08/events/event'",
        "",
      )
      .replace(/ ([A-Za-z]+)='/g, (_match: string, name: string): string => {
        return ` ${name.toLowerCase()}='`;
      }),
  );

  return selectsOf(query).some((select: string): boolean => {
    return event.evaluate(
      select,
      event,
      null,
      xmlWindow.XPathResult.BOOLEAN_TYPE,
      null,
    ).booleanValue;
  });
}

/*
 * What only a domain controller has, in the default of every Windows host
 * (#14353): the logs of the directory, of its replication and of the DNS
 * server, and the directory's counters. A host without them runs on, so
 * nobody has to say which of the hosts is a controller.
 */
describe("of a domain controller, a Windows host sends the directory's errors and numbers", () => {
  const LEVELS: Array<[string, string, boolean]> = [
    ["0", "written whatever the level of the log", false],
    ["1", "critical", true],
    ["2", "an error", true],
    ["3", "a warning", true],
    ["4", "information", false],
    ["5", "verbose", false],
  ];

  function receiversOfDefault(): Record<string, unknown> {
    return parse(getHostCollectorDefaultConfig(HostCollectorOsType.Windows))
      .receivers;
  }

  test("the three logs a controller has beside those of every server, by the names Windows gives them", () => {
    expect(
      WINDOWS_DIRECTORY_CHANNELS.map((log: { channel: string }): string => {
        return log.channel;
      }),
    ).toEqual(["Directory Service", "DFS Replication", "DNS Server"]);
  });

  test.each(
    WINDOWS_DIRECTORY_CHANNELS.map(
      (log: { receiver: string; channel: string }): [string, string] => {
        return [log.channel, log.receiver];
      },
    ),
  )(
    "%s is read by a receiver of its own, errors and warnings only, each line its message with the log and the event it is of",
    (channel: string, name: string) => {
      const receiver: Record<string, unknown> = receiversOfDefault()[
        name
      ] as Record<string, unknown>;
      const { query, ...settings } = receiver;

      expect(settings).toEqual({
        start_at: "end",
        ignore_channel_errors: true,
        attributes: {
          "winlog.channel": channel,
          "winlog.event_id": "EXPR(string(body.event_id.id))",
        },
        // An event whose message Windows does not have stays whole.
        operators: [
          {
            type: "move",
            if: 'body.message != nil and body.message != ""',
            from: "body.message",
            to: "body",
          },
        ],
      });

      const xml: Document = readXml(query as string);
      expect(xml.getElementsByTagName("parsererror")).toHaveLength(0);
      expect(xml.documentElement.tagName).toBe("QueryList");
      const paths: Array<string | null> = ["Query", "Select"].flatMap(
        (tag: string): Array<string | null> => {
          return Array.from(xml.getElementsByTagName(tag)).map(
            (element: Element): string | null => {
              return element.getAttribute("Path");
            },
          );
        },
      );
      expect(paths).toEqual([channel, channel]);

      for (const [level, what, isSent] of LEVELS) {
        const event: string = xmlBody(
          windowsEvent(
            1311,
            "Microsoft-Windows-ActiveDirectory_DomainService",
            channel,
            [],
          ),
        ).replace("<Level>0</Level>", `<Level>${level}</Level>`);

        expect(event).toContain(`<Level>${level}</Level>`);
        expect([what, selectsEvent(query as string, event)]).toEqual([
          what,
          isSent,
        ]);
      }
    },
  );

  test("the counters are the directory's of a controller, each by OpenTelemetry's name and unit for it", () => {
    expect(
      receiversOfDefault()["windows_perf_counters/active_directory"],
    ).toEqual({
      collection_interval: "30s",
      metrics: {
        "active_directory.ds.ldap.client.session.count": {
          description: "The number of connected LDAP client sessions.",
          unit: "{sessions}",
          gauge: null,
        },
        "active_directory.ds.ldap.bind.rate": {
          description: "The number of successful LDAP binds per second.",
          unit: "{binds}/s",
          gauge: null,
        },
        "active_directory.ds.ldap.bind.last_successful.time": {
          description: "The time the last successful LDAP bind took.",
          unit: "ms",
          gauge: null,
        },
        "active_directory.ds.ldap.search.rate": {
          description: "The number of LDAP searches per second.",
          unit: "{searches}/s",
          gauge: null,
        },
        "active_directory.ds.replication.operation.pending": {
          description: "The number of replication operations that wait.",
          unit: "{operations}",
          gauge: null,
        },
      },
      perfcounters: [
        {
          object: "DirectoryServices",
          instances: ["NTDS"],
          counters: [
            {
              name: "LDAP Client Sessions",
              metric: "active_directory.ds.ldap.client.session.count",
            },
            {
              name: "LDAP Successful Binds/sec",
              metric: "active_directory.ds.ldap.bind.rate",
            },
            {
              name: "LDAP Bind Time",
              metric: "active_directory.ds.ldap.bind.last_successful.time",
            },
            {
              name: "LDAP Searches/sec",
              metric: "active_directory.ds.ldap.search.rate",
            },
            {
              name: "DRA Pending Replication Operations",
              metric: "active_directory.ds.replication.operation.pending",
            },
          ],
        },
      ],
    });
  });

  test("the receiver that stops the collector on every other host is not in it", () => {
    const text: string = getHostCollectorDefaultConfig(
      HostCollectorOsType.Windows,
    );
    expect(text).not.toContain("active_directory_ds");
    expect(text).not.toContain("activedirectoryds");
  });

  test("no other system's default asks for them", () => {
    for (const osType of [
      HostCollectorOsType.Linux,
      HostCollectorOsType.MacOS,
      HostCollectorOsType.Any,
    ]) {
      expect(getHostCollectorDefaultConfig(osType)).not.toMatch(
        /Directory|active_directory|windows_/,
      );
    }
  });
});

/*
 * Of the Security log, a Windows host sends only what Security Events reads
 * (#12454): on a domain controller or a file server the rest - network and
 * service logons, logoffs, special privileges, Kerberos tickets, object
 * access - is most of the log, tens to hundreds of events a second that
 * nothing in OneUptime reads. The query's ids are written out beside the
 * default, and these tests hold them to the parser's tables: the same ids,
 * and an event the parser keeps is one the query selects, read the way
 * Windows reads it, an XPath per Select over the event's own XML.
 */
describe("of the Security log, a Windows host sends what Security Events reads", () => {
  /*
   * The parser's events that Windows writes to the Security log: all of
   * Security-Auditing's, and the event log service's but 104, the System
   * log cleared, which is written to the System log.
   */
  const SECURITY_LOG_PROVIDERS: Array<string> = [
    WINDOWS_PROVIDERS.securityAuditing,
    WINDOWS_PROVIDERS.eventLog,
  ];

  function securityLogIdsOf(provider: string): Array<string> {
    return getWindowsEventIds(provider).filter((eventId: string): boolean => {
      return !(provider === WINDOWS_PROVIDERS.eventLog && eventId === "104");
    });
  }

  function querySelects(spec: WindowsEventSpec): boolean {
    return selectsEvent(WINDOWS_SECURITY_LOG_QUERY, xmlBody(spec));
  }

  // Whether Security Events makes a security event of it, sent as the collector sends it.
  function parserKeeps(spec: WindowsEventSpec): boolean {
    return (
      WindowsEventLogParser.parse(
        logLine(collectorOtlpBody(spec), { "host.name": "win-01" }),
      ).length > 0
    );
  }

  function securityLogEvent(
    eventId: string,
    provider: string,
  ): WindowsEventSpec {
    if (eventId === "4624") {
      return successfulSignIn();
    }
    if (eventId === "4625") {
      return failedSignIn();
    }
    if (eventId === "4688") {
      return processCreated();
    }
    if (provider === WINDOWS_PROVIDERS.eventLog) {
      return windowsEvent(Number(eventId), provider, "Security", [], {
        userData: {
          name: "LogFileCleared",
          fields: [
            ["SubjectUserSid", "S-1-5-21-1-2-3-500"],
            ["SubjectUserName", "admin"],
            ["SubjectDomainName", "CORP"],
            ["SubjectLogonId", "0x8dcdc"],
          ],
        },
      });
    }

    return windowsEvent(Number(eventId), provider, "Security", [
      ["SubjectUserSid", "S-1-5-21-1-2-3-500"],
      ["SubjectUserName", "admin"],
      ["SubjectDomainName", "CORP"],
      ["SubjectLogonId", "0x8dcdc"],
      ["TargetUserSid", "S-1-5-21-1-2-3-1104"],
      ["TargetUserName", "alice"],
      ["TargetDomainName", "CORP"],
      ["MemberName", "CN=alice,OU=Staff,DC=corp,DC=example"],
      ["ServiceName", "updater"],
      ["ServiceFileName", "C:\\ProgramData\\updater.exe"],
      ["TaskName", "\\Updater"],
    ]);
  }

  test("the receiver reads the query, and never a channel beside it, which the receiver refuses", () => {
    const config: ParsedConfig = parse(
      getHostCollectorDefaultConfig(HostCollectorOsType.Windows),
    );

    expect(config.receivers["windows_event_log/security"]).toEqual({
      query: `${WINDOWS_SECURITY_LOG_QUERY}\n`,
      start_at: "end",
    });
    expect(
      getHostCollectorDefaultConfig(HostCollectorOsType.Windows),
    ).toContain(
      `  windows_event_log/security:\n${WINDOWS_SECURITY_LOG_RECEIVER_SETTINGS}\n`,
    );

    // A receiver reads its log whole, by its channel, or asks it with a query.
    for (const name of Object.keys(config.receivers)) {
      if (!name.startsWith("windows_event_log/")) {
        continue;
      }
      const receiver: Record<string, unknown> = config.receivers[
        name
      ] as Record<string, unknown>;
      expect([name, "channel" in receiver && "query" in receiver]).toEqual([
        name,
        false,
      ]);
      expect([name, "channel" in receiver || "query" in receiver]).toEqual([
        name,
        true,
      ]);
    }
  });

  test("the query is Event Viewer's form: one query of the Security log, a few event ids to a Select, in Windows' own names", () => {
    const query: Document = readXml(WINDOWS_SECURITY_LOG_QUERY);

    expect(query.getElementsByTagName("parsererror")).toHaveLength(0);
    expect(query.documentElement.tagName).toBe("QueryList");

    const queries: Array<Element> = Array.from(
      query.getElementsByTagName("Query"),
    );
    expect(queries).toHaveLength(1);
    expect(queries[0]!.getAttribute("Id")).toBe("0");
    expect(queries[0]!.getAttribute("Path")).toBe("Security");

    const selects: Array<Element> = Array.from(
      query.getElementsByTagName("Select"),
    );
    expect(selects.length).toBeGreaterThan(1);

    for (const select of selects) {
      const xpath: string = select.textContent || "";

      expect(select.getAttribute("Path")).toBe("Security");
      // Windows refuses an expression past a certain complexity.
      expect([xpath, (xpath.match(/[=]/g) || []).length <= 10]).toEqual([
        xpath,
        true,
      ]);
      // Every name in it is Windows' own, spelled as Windows spells it.
      expect(
        new Set(xpath.replace(/'[^']*'/g, "").match(/[A-Za-z]+/g)),
      ).toEqual(
        new Set(
          xpath.includes("EventData")
            ? [
                "System",
                "Provider",
                "Name",
                "and",
                "EventID",
                "EventData",
                "Data",
                "or",
              ]
            : xpath.includes(" or ")
              ? ["System", "Provider", "Name", "and", "EventID", "or"]
              : ["System", "Provider", "Name", "and", "EventID"],
        ),
      );
    }
  });

  test("it asks for the events the parser reads of the Security log, by provider, and no others", () => {
    // Each Select's provider and event ids, as Windows reads them.
    const PROVIDER: RegExp = /Provider\[@Name='([^']+)'\]/;
    const asked: Array<string> = selectsOf(WINDOWS_SECURITY_LOG_QUERY).flatMap(
      (select: string): Array<string> => {
        const provider: string = PROVIDER.exec(select)?.[1] || "";

        return Array.from(select.matchAll(/EventID=(\d+)/g)).map(
          (match: RegExpMatchArray): string => {
            return `${provider} ${match[1]}`;
          },
        );
      },
    );
    const parsed: Array<string> = SECURITY_LOG_PROVIDERS.flatMap(
      (provider: string): Array<string> => {
        return securityLogIdsOf(provider).map((eventId: string): string => {
          return `${provider} ${eventId}`;
        });
      },
    );

    expect(new Set(asked)).toEqual(new Set(parsed));
    // 4624 once to a Select of its logon types, every other id once.
    expect(
      asked.filter((id: string): boolean => {
        return !id.endsWith(" 4624");
      }),
    ).toHaveLength(parsed.length - 1);
    // Sign-ins, processes, accounts, groups, services, tasks, the audit policy, the log cleared.
    expect(parsed).toEqual(
      expect.arrayContaining(
        [
          "4624",
          "4625",
          "4688",
          "4720",
          "4732",
          "4740",
          "4697",
          "4698",
          "4719",
        ].map((eventId: string): string => {
          return `${WINDOWS_PROVIDERS.securityAuditing} ${eventId}`;
        }),
      ),
    );
    expect(parsed).toContain(`${WINDOWS_PROVIDERS.eventLog} 1102`);

    // The tables the query is written from, in the parser's names.
    expect(
      WINDOWS_SECURITY_LOG_EVENT_IDS.map(
        (provider: { provider: string }): string => {
          return provider.provider;
        },
      ),
    ).toEqual(SECURITY_LOG_PROVIDERS);
    expect(WINDOWS_SECURITY_LOG_SIGN_IN_LOGON_TYPES.map(String)).toEqual(
      Array.from(KEPT_LOGON_TYPES.keys()).sort(
        (a: string, b: string): number => {
          return Number(a) - Number(b);
        },
      ),
    );
  });

  test("it selects each of those events as Windows renders it", () => {
    for (const provider of SECURITY_LOG_PROVIDERS) {
      for (const eventId of securityLogIdsOf(provider)) {
        expect([
          provider,
          eventId,
          querySelects(securityLogEvent(eventId, provider)),
        ]).toEqual([provider, eventId, true]);
      }
    }
  });

  test("the System log cleared, the parser's other cleared log, comes in with the System log, read whole", () => {
    const systemLogCleared: WindowsEventSpec = windowsEvent(
      104,
      WINDOWS_PROVIDERS.eventLog,
      "System",
      [],
      {
        userData: {
          name: "LogFileCleared",
          fields: [
            ["SubjectUserName", "admin"],
            ["SubjectDomainName", "CORP"],
            ["Channel", "System"],
          ],
        },
      },
    );

    expect(getWindowsEventIds(WINDOWS_PROVIDERS.eventLog)).toContain("104");
    expect(parserKeeps(systemLogCleared)).toBe(true);
    expect(
      parse(getHostCollectorDefaultConfig(HostCollectorOsType.Windows))
        .receivers["windows_event_log/system"],
    ).toEqual({ channel: "System", start_at: "end" });
  });

  test("an event Security Events keeps is one the query selects", () => {
    for (const provider of SECURITY_LOG_PROVIDERS) {
      for (const eventId of securityLogIdsOf(provider)) {
        const event: WindowsEventSpec = securityLogEvent(eventId, provider);

        if (parserKeeps(event)) {
          expect([eventId, querySelects(event)]).toEqual([eventId, true]);
        }
      }
    }

    // The events the tests above build are ones it keeps, most of them.
    expect(parserKeeps(failedSignIn())).toBe(true);
    expect(parserKeeps(successfulSignIn())).toBe(true);
    expect(parserKeeps(processCreated())).toBe(true);
    expect(
      parserKeeps(securityLogEvent("1102", WINDOWS_PROVIDERS.eventLog)),
    ).toBe(true);
  });

  test("of the successful sign-ins, the logon types a person made, as the parser keeps them, and no others", () => {
    for (let logonType: number = 0; logonType <= 13; logonType++) {
      const signIn: WindowsEventSpec = successfulSignIn({
        LogonType: String(logonType),
      });
      const kept: boolean = KEPT_LOGON_TYPES.has(String(logonType));

      expect([logonType, querySelects(signIn), parserKeeps(signIn)]).toEqual([
        logonType,
        kept,
        kept,
      ]);
    }

    // Network, batch, service and unlock logons: most of a domain controller's log.
    for (const noisy of NOISY_LOGON_TYPES) {
      expect(querySelects(successfulSignIn({ LogonType: noisy }))).toBe(false);
    }
  });

  test("the events nothing in OneUptime reads stay on the host", () => {
    for (const eventId of [
      // Logoffs, special privileges, Kerberos and NTLM, object access, the firewall.
      "4634",
      "4647",
      "4672",
      "4768",
      "4769",
      "4770",
      "4776",
      "4656",
      "4658",
      "4662",
      "4663",
      "4690",
      "4703",
      "4798",
      "4799",
      "5140",
      "5145",
      "5156",
      "5158",
    ]) {
      const event: WindowsEventSpec = securityLogEvent(
        eventId,
        WINDOWS_PROVIDERS.securityAuditing,
      );

      expect([eventId, querySelects(event), parserKeeps(event)]).toEqual([
        eventId,
        false,
        false,
      ]);
    }

    // An id the parser reads, from a provider that is not the one it reads it of.
    expect(
      querySelects({
        ...failedSignIn(),
        provider: "Microsoft-Windows-Some-Other-Provider",
      }),
    ).toBe(false);
  });

  /*
   * The Dashboard shows the defaults, and loads this module to: the parser
   * would bring the date and query libraries it reads events with (about
   * 1.2 MB minified, against the module's 12 KB) into every Host page.
   */
  test("the default's module holds the ids itself, and does not load the parser", () => {
    const source: string = fs.readFileSync(
      path.join(
        __dirname,
        "../../../Utils/HostCollector/HostCollectorDefaultConfig.ts",
      ),
      "utf8",
    );

    expect(source).not.toMatch(/from "[^"]*SecurityEvent\//);
  });
});

describe("what the installer found on a host", () => {
  test("is read from the supervisor's description, true or false", () => {
    expect(
      readHostCollectorHostFeatures({ journald: "true", systemd: "false" }),
    ).toEqual({ journald: true, systemd: false });
    expect(
      readHostCollectorHostFeatures({ journald: "false", systemd: "true" }),
    ).toEqual({ journald: false, systemd: true });
    // Anything but "true" is false.
    expect(
      readHostCollectorHostFeatures({ journald: "yes", systemd: undefined }),
    ).toEqual({ journald: false, systemd: false });
  });

  test("a supervisor OneUptime's installer did not set up says nothing", () => {
    expect(
      readHostCollectorHostFeatures({ journald: null, systemd: undefined }),
    ).toBeNull();
  });

  test("is stored as a short list, and read back the same", () => {
    for (const [, features] of LINUX_FEATURE_SETS) {
      expect(
        hostCollectorHostFeaturesFromText(
          hostCollectorHostFeaturesToText(features),
        ),
      ).toEqual(features);
    }

    expect(hostCollectorHostFeaturesToText(ALL_HOST_FEATURES)).toBe(
      "journald,systemd",
    );
    expect(hostCollectorHostFeaturesToText(UNKNOWN_HOST_FEATURES)).toBe("");
    expect(hostCollectorHostFeaturesFromText(" systemd , journald ")).toEqual(
      ALL_HOST_FEATURES,
    );
    expect(hostCollectorHostFeaturesFromText(null)).toBeNull();
    expect(hostCollectorHostFeaturesFromText(undefined)).toBeNull();
  });
});
