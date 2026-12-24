import { getAllCephMetrics } from "../../../Types/Monitor/CephMetricCatalog";
import { getAllDockerMetrics } from "../../../Types/Monitor/DockerMetricCatalog";
import { getAllDockerSwarmMetrics } from "../../../Types/Monitor/DockerSwarmMetricCatalog";
import { getAllHostMetrics } from "../../../Types/Monitor/HostMetricCatalog";
import { getAllIoTMetrics } from "../../../Types/Monitor/IotMetricCatalog";
import { getAllKubernetesMetrics } from "../../../Types/Monitor/KubernetesMetricCatalog";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import { getAllOpenStackMetrics } from "../../../Types/Monitor/OpenStackMetricCatalog";
import { getAllPodmanMetrics } from "../../../Types/Monitor/PodmanMetricCatalog";
import { getAllProxmoxMetrics } from "../../../Types/Monitor/ProxmoxMetricCatalog";
import {
  StorageArrayAlertTemplate,
  getAllStorageArrayAlertTemplates,
} from "../../../Types/Monitor/StorageArrayAlertTemplates";
import { getAllStorageArrayMetrics } from "../../../Types/Monitor/StorageArrayMetricCatalog";
import { getAllVMwareMetrics } from "../../../Types/Monitor/VMwareMetricCatalog";
import { getAllXcpNgMetrics } from "../../../Types/Monitor/XcpNgMetricCatalog";
import ObjectID from "../../../Types/ObjectID";
import { StorageArrayPlatform } from "../../../Types/StorageArray/StorageArrayPlatform";
import StorageArrayPlatformRegistry from "../../../Types/StorageArray/StorageArrayPlatformRegistry";
import getStoredMetricName from "../../../Utils/Metrics/StoredMetricName";
import { describe, expect, test } from "@jest/globals";

/*
 * EVERY METRIC IS NAMED AS IT IS STORED (#17993).
 *
 * A monitor, a chart and a page ask for a metric by the name written here.
 * An exporter's own `powerstore_hardware_Drive_state` is stored as
 * `powerstore_hardware_drive_state`: asked for with its capital it finds
 * nothing, and nobody is told that the drive has failed.
 */

const notAsStored: (names: ReadonlyArray<string>) => Array<string> = (
  names: ReadonlyArray<string>,
): Array<string> => {
  return names.filter((name: string): boolean => {
    return name !== getStoredMetricName(name);
  });
};

// The value of every `metricName` in a step, wherever it stands.
const metricNamesIn: (value: unknown) => Array<string> = (
  value: unknown,
): Array<string> => {
  if (!value || typeof value !== "object") {
    return [];
  }

  return Object.entries(value).flatMap(
    ([key, held]: [string, unknown]): Array<string> => {
      return key === "metricName" && typeof held === "string"
        ? [held]
        : metricNamesIn(held);
    },
  );
};

type Metrics = ReadonlyArray<{ metricName: string }>;

const CATALOGUES: Array<[string, Metrics]> = [
  ["Ceph", getAllCephMetrics()],
  ["Docker", getAllDockerMetrics()],
  ["Docker Swarm", getAllDockerSwarmMetrics()],
  ["Host", getAllHostMetrics()],
  ["IoT", getAllIoTMetrics()],
  ["Kubernetes", getAllKubernetesMetrics()],
  ["OpenStack", getAllOpenStackMetrics()],
  ["Podman", getAllPodmanMetrics()],
  ["Proxmox", getAllProxmoxMetrics()],
  ["Storage Array", getAllStorageArrayMetrics()],
  ["VMware", getAllVMwareMetrics()],
  ["XCP-ng", getAllXcpNgMetrics()],
];

describe("every metric is named as it is stored", () => {
  test.each(CATALOGUES)(
    "in the catalogue of %s",
    (_: string, metrics: Metrics) => {
      expect(metrics.length).toBeGreaterThan(0);
      expect(
        notAsStored(
          metrics.map((metric: { metricName: string }): string => {
            return metric.metricName;
          }),
        ),
      ).toEqual([]);
    },
  );

  test("in the lists that tell what a storage array's series are of", () => {
    for (const platform of StorageArrayPlatformRegistry.getPlatforms() as Array<StorageArrayPlatform>) {
      expect(
        notAsStored([
          ...platform.snapshotMetricNames,
          ...platform.metricFamilies.map(
            (family: { prefix: string }): string => {
              return family.prefix;
            },
          ),
        ]),
      ).toEqual([]);
    }
  });

  test("in the alerts recommended for a storage array", () => {
    const named: Array<string> = getAllStorageArrayAlertTemplates().flatMap(
      (template: StorageArrayAlertTemplate): Array<string> => {
        const step: MonitorStep = template.getMonitorStep({
          arrayIdentifier: "array-1",
          onlineMonitorStatusId: ObjectID.generate(),
          offlineMonitorStatusId: ObjectID.generate(),
          defaultIncidentSeverityId: ObjectID.generate(),
          defaultAlertSeverityId: ObjectID.generate(),
          monitorName: "Array",
        });

        return metricNamesIn(step.data?.storageArrayMonitor);
      },
    );

    expect(named).toContain("powerstore_hardware_drive_state");
    expect(notAsStored(named)).toEqual([]);
  });
});
