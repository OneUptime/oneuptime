import Dictionary from "../../../Types/Dictionary";
import { JSONObject } from "../../../Types/JSON";
import MetricQueryConfigData from "../../../Types/Metrics/MetricQueryConfigData";
import {
  OpenStackResourceFilters,
  getOpenStackFilterAttributes,
} from "../../../Types/Monitor/MonitorStepOpenStackMonitor";
import {
  StorageArrayResourceFilters,
  StorageArrayResourceScope,
} from "../../../Types/Monitor/MonitorStepStorageArrayMonitor";
import MonitorType from "../../../Types/Monitor/MonitorType";
import {
  OpenStackMetricDefinition,
  getAllOpenStackMetrics,
  getOpenStackMetricByMetricName,
} from "../../../Types/Monitor/OpenStackMetricCatalog";
import {
  getStorageArrayMetricByMetricName,
  getStorageArrayObjectLabel,
} from "../../../Types/Monitor/StorageArrayMetricCatalog";
import {
  StorageArrayMetricDefinition,
  StorageArrayPlatform,
} from "../../../Types/StorageArray/StorageArrayPlatform";
import StorageArrayPlatformRegistry from "../../../Types/StorageArray/StorageArrayPlatformRegistry";
import MonitorStepMetricQueries, {
  MetricMonitorStepSettings,
  StorageArrayResourceFilterScopes,
} from "../../../Utils/Monitor/MonitorStepMetricQueries";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * THE RUST SERVER READS A MONITOR'S METRICS AS THE DASHBOARD CHARTS THEM (#17967).
 *
 * A monitor that is narrowed to a host, a project or a volume reads each
 * metric by the label that metric names it with. A label the metric does not
 * have finds nothing, and nobody is told that the host is down. The server
 * cannot run the catalogues, so what they say is written to two files:
 *
 *   platform_filter_labels.json  the labels, which the server reads itself;
 *   monitor_reads.json           settings of every type of monitor with the
 *                                filters its metrics are read by, which a
 *                                test holds the server to.
 *
 * When this fails, run it once with UPDATE_RUST_MONITOR_READS=1, and then
 * Rust's tests: cargo test -p ou-monitor resource_parts.
 */

const OU_MONITOR: string = path.resolve(
  __dirname,
  "../../../../../rust/crates/ou-monitor",
);
const LABELS_FILE: string = path.join(
  OU_MONITOR,
  "src/platform_filter_labels.json",
);
const READS_FILE: string = path.join(
  OU_MONITOR,
  "tests/fixtures/monitor_reads.json",
);

// A filter of a monitor's settings, and the label it compares.
type FilterLabel = [string, string];

const OPENSTACK_FILTERS: Array<keyof OpenStackResourceFilters> = [
  "availabilityZone",
  "hypervisorName",
  "serviceName",
  "projectId",
];

const STORAGE_ARRAY_FILTERS: Array<keyof StorageArrayResourceFilters> =
  Object.keys(StorageArrayResourceFilterScopes) as Array<
    keyof StorageArrayResourceFilters
  >;

const openStackLabels: (
  seriesLabels: ReadonlyArray<string> | undefined,
) => Array<FilterLabel> = (
  seriesLabels: ReadonlyArray<string> | undefined,
): Array<FilterLabel> => {
  return OPENSTACK_FILTERS.flatMap(
    (filter: keyof OpenStackResourceFilters): Array<FilterLabel> => {
      return Object.keys(
        getOpenStackFilterAttributes({
          resourceFilters: { [filter]: "name" },
          seriesLabels: seriesLabels,
        }),
      ).map((label: string): FilterLabel => {
        return [filter, label];
      });
    },
  );
};

const storageArrayLabels: (
  system: string,
  metricName?: string,
) => Array<FilterLabel> = (
  system: string,
  metricName?: string,
): Array<FilterLabel> => {
  const ownScope: StorageArrayResourceScope | undefined = metricName
    ? getStorageArrayMetricByMetricName(metricName)?.defaultResourceScope
    : undefined;

  return STORAGE_ARRAY_FILTERS.flatMap(
    (filter: keyof StorageArrayResourceFilters): Array<FilterLabel> => {
      const scope: StorageArrayResourceScope =
        StorageArrayResourceFilterScopes[filter];
      const label: string | null =
        metricName && scope !== ownScope
          ? null
          : getStorageArrayObjectLabel(scope, system, metricName);

      return label ? [[filter, label]] : [];
    },
  );
};

// The names of a catalogue's metrics, each once: several entries share one.
const namesOf: (
  metrics: ReadonlyArray<{ metricName: string }>,
) => Array<string> = (
  metrics: ReadonlyArray<{ metricName: string }>,
): Array<string> => {
  return Array.from(
    new Set(
      metrics.map((metric: { metricName: string }): string => {
        return metric.metricName;
      }),
    ),
  ).sort();
};

// An object with a line for each of its entries, so that a change reads as one.
const inLines: (entries: Array<[string, unknown]>, indent: string) => string = (
  entries: Array<[string, unknown]>,
  indent: string,
): string => {
  const lines: Array<string> = entries.map(
    ([key, value]: [string, unknown]): string => {
      return `${indent}  ${JSON.stringify(key)}: ${JSON.stringify(value)}`;
    },
  );

  return `{\n${lines.join(",\n")}\n${indent}}`;
};

const labelsFile: () => string = (): string => {
  const openStack: Array<[string, unknown]> = namesOf(
    getAllOpenStackMetrics(),
  ).map((name: string): [string, unknown] => {
    const metric: OpenStackMetricDefinition =
      getOpenStackMetricByMetricName(name)!;
    return [name, openStackLabels(metric.identityAttributes)];
  });
  const storageArrays: Array<string> =
    StorageArrayPlatformRegistry.getPlatforms().map(
      (platform: StorageArrayPlatform): string => {
        const own: Array<[string, unknown]> = namesOf(platform.metrics).flatMap(
          (name: string): Array<[string, unknown]> => {
            const [label]: Array<FilterLabel> = storageArrayLabels(
              platform.storageSystem,
              name,
            );
            return label ? [[name, label]] : [];
          },
        );
        return `    {
      "system": ${JSON.stringify(platform.storageSystem)},
      "metricPrefix": ${JSON.stringify(platform.metricPrefix)},
      "labels": ${JSON.stringify(storageArrayLabels(platform.storageSystem))},
      "metrics": ${inLines(own, "      ")}
    }`;
      },
    );

  return `{
  "openStack": {
    "unknownMetric": ${JSON.stringify(openStackLabels(undefined))},
    "metrics": ${inLines(openStack, "    ")}
  },
  "storageArrays": [
${storageArrays.join(",\n")}
  ]
}
`;
};

interface Case {
  monitorType: MonitorType;
  settings: JSONObject;
  metricName?: string;
}

// Settings with each of these filters alone, and with all of them at once.
const eachAndAll: (
  monitorType: MonitorType,
  resource: JSONObject,
  filtersKey: string,
  filters: Array<JSONObject>,
) => Array<Case> = (
  monitorType: MonitorType,
  resource: JSONObject,
  filtersKey: string,
  filters: Array<JSONObject>,
): Array<Case> => {
  const all: JSONObject = Object.assign({}, ...filters);

  return [
    { monitorType, settings: {} },
    { monitorType, settings: resource },
    ...[...filters, all].map((set: JSONObject): Case => {
      return { monitorType, settings: { ...resource, [filtersKey]: set } };
    }),
  ];
};

const IMAGES: Array<string> = [
  "nginx",
  "nginx:1.27",
  "registry.example.com:5000/team/app",
  "nginx@sha256:0123456789abcdef",
  "nginx:1.27@sha256:0123456789abcdef",
  "team/app@latest",
  "ng*nx",
];

const OPENSTACK_METRICS: Array<string> = [
  "openstack_nova_agent_state",
  "openstack_nova_server_status",
  "openstack_nova_up",
  "openstack_neutron_agent_state",
  "openstack_neutron_router",
  "openstack_cinder_volume_gb",
  "openstack.instance.cpu.utilization",
  "a.metric.of.my.own",
];

// One metric of each kind of object that a platform has metrics of.
const metricOfEachKind: (platform: StorageArrayPlatform) => Array<string> = (
  platform: StorageArrayPlatform,
): Array<string> => {
  const byKind: Dictionary<string> = {};

  for (const metric of platform.metrics as Array<StorageArrayMetricDefinition>) {
    const kind: string = `${metric.defaultResourceScope} ${metric.objectLabel}`;
    byKind[kind] = byKind[kind] || metric.metricName;
  }

  return Object.values(byKind);
};

const cases: () => Array<Case> = (): Array<Case> => {
  const all: Array<Case> = [
    { monitorType: MonitorType.Host, settings: {} },
    {
      monitorType: MonitorType.Host,
      settings: { hostIdentifier: " Web-ÅÄÖ-01 " },
    },
    ...[MonitorType.Docker, MonitorType.Podman].flatMap(
      (monitorType: MonitorType): Array<Case> => {
        return eachAndAll(
          monitorType,
          { hostIdentifier: "Web-ÅÄÖ-01" },
          "containerFilters",
          [{ containerName: "api" }, { containerImage: "nginx:1.27" }],
        );
      },
    ),
    ...eachAndAll(
      MonitorType.DockerSwarm,
      { clusterIdentifier: "swarm-1" },
      "resourceFilters",
      [
        { containerName: "shop_api.1.x" },
        { nodeName: "node-1" },
        { serviceName: "shop_api" },
        { tasksOnly: true },
        { containerImage: "nginx" },
      ],
    ),
    ...IMAGES.map((image: string): Case => {
      return {
        monitorType: MonitorType.DockerSwarm,
        settings: { resourceFilters: { containerImage: image } },
      };
    }),
    ...eachAndAll(
      MonitorType.Kubernetes,
      { clusterIdentifier: "prod" },
      "resourceFilters",
      [
        { namespace: "payments" },
        { nodeName: "node-1" },
        { podName: "api-0" },
        { workloadName: " api " },
        { workloadType: "StatefulSet" },
      ],
    ),
    ...["Deployment", "daemonset", "CronJob", " Cron Job ", "7"].map(
      (workloadType: string): Case => {
        return {
          monitorType: MonitorType.Kubernetes,
          settings: { resourceFilters: { workloadName: "api", workloadType } },
        };
      },
    ),
    ...eachAndAll(
      MonitorType.Proxmox,
      { clusterIdentifier: "pve" },
      "resourceFilters",
      [
        { scope: "storage" },
        { pveId: "local-lvm" },
        { nodeName: "pve1" },
        { guestId: "qemu/100" },
      ],
    ),
    {
      monitorType: MonitorType.Proxmox,
      settings: { resourceFilters: { scope: "guest", pveId: "100" } },
    },
    ...eachAndAll(
      MonitorType.VMware,
      { vcenterIdentifier: "vc-1" },
      "resourceFilters",
      [
        { datacenterName: " DC1 " },
        { clusterName: "C1" },
        { hostName: "esx-01" },
        { vmName: "db-01" },
        { datastoreName: "ds-1" },
        { resourcePoolPath: "/DC1/host/C1/Resources/pool" },
      ],
    ),
    ...eachAndAll(
      MonitorType.XcpNg,
      { poolIdentifier: " 1E8B7C4A-3F2D-4B6E-9A1C-0D5E7F9B2A3C " },
      "resourceFilters",
      [
        { scope: "VM" },
        { xcpNgId: "B1B2C3D4-0000-4000-8000-000000000011" },
        { hostName: " XCP-Host-01 " },
      ],
    ),
    ...eachAndAll(
      MonitorType.Ceph,
      { clusterIdentifier: "ceph-1" },
      "resourceFilters",
      [{ osdId: "osd.3" }, { poolId: "2" }],
    ),
    ...eachAndAll(
      MonitorType.IoTDevice,
      { fleetIdentifier: " Ware*house? " },
      "resourceFilters",
      [{ scope: "device" }, { deviceId: "sensor-1" }, { deviceType: "meter" }],
    ),
    ...OPENSTACK_METRICS.map((metricName: string): Case => {
      return {
        monitorType: MonitorType.OpenStack,
        settings: {
          cloudIdentifier: "cloud-1",
          resourceFilters: {
            regionName: " RegionOne ",
            availabilityZone: "az-1",
            hypervisorName: "compute-1",
            serviceName: "nova-compute",
            projectId: "project-1",
          },
        },
        metricName,
      };
    }),
  ];
  const objects: JSONObject = {
    volumeName: "volume-1",
    hostName: "host-1",
    podName: "pod-1",
    componentName: "component-1",
    fileSystemName: "file-system-1",
    bucketName: "bucket-1",
  };

  for (const platform of StorageArrayPlatformRegistry.getPlatforms()) {
    for (const metricName of [
      ...metricOfEachKind(platform),
      "a.metric.of.my.own",
    ]) {
      all.push({
        monitorType: MonitorType.StorageArray,
        settings: {
          arrayIdentifier: "array-1",
          storageSystem: platform.storageSystem,
          resourceFilters: objects,
        },
        metricName,
      });
    }
    // A monitor of every array, and one whose platform nobody knows.
    all.push(
      ...["", "acme.box"].map((storageSystem: string): Case => {
        return {
          monitorType: MonitorType.StorageArray,
          settings: { storageSystem, resourceFilters: objects },
          metricName: platform.metrics[0]!.metricName,
        };
      }),
    );
  }

  return all;
};

const readsOf: (written: Case) => Dictionary<unknown> = (
  written: Case,
): Dictionary<unknown> => {
  return (
    MonitorStepMetricQueries.getReadAttributes({
      monitorType: written.monitorType,
      settings: written.settings as unknown as MetricMonitorStepSettings,
      queryConfig: {
        metricQueryData: { filterData: { metricName: written.metricName } },
      } as unknown as MetricQueryConfigData,
    }) || {}
  );
};

const readsFile: () => string = (): string => {
  const lines: Array<string> = cases().map((written: Case): string => {
    return `  ${JSON.stringify({ ...written, reads: readsOf(written) })}`;
  });

  return `[\n${lines.join(",\n")}\n]\n`;
};

describe("RustMonitorReadsGuard", () => {
  test.each([
    ["the labels the server reads metrics by", LABELS_FILE, labelsFile],
    ["what the server's test holds it to", READS_FILE, readsFile],
  ])("%s", (_name: string, file: string, write: () => string) => {
    const expected: string = write();

    if (process.env["UPDATE_RUST_MONITOR_READS"] === "1") {
      fs.writeFileSync(file, expected);
    }

    const actual: string = fs.existsSync(file)
      ? fs.readFileSync(file, "utf8")
      : "";

    // Written again with UPDATE_RUST_MONITOR_READS=1 npx jest RustMonitorReadsGuard.
    expect(actual).toBe(expected);
    expect(() => {
      return JSON.parse(expected);
    }).not.toThrow();
  });

  test("a platform's metrics are told by the start of their names", () => {
    for (const platform of StorageArrayPlatformRegistry.getPlatforms()) {
      expect(platform.metricPrefix).toBeTruthy();

      for (const metric of platform.metrics) {
        expect(
          StorageArrayPlatformRegistry.getPlatformByMetricName(
            metric.metricName,
          ),
        ).toBe(platform);
      }
    }
  });
});
