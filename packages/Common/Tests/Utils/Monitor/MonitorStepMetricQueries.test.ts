import { describe, expect, test } from "@jest/globals";
import AggregationInterval from "../../../Types/BaseDatabase/AggregationInterval";
import NotNull from "../../../Types/BaseDatabase/NotNull";
import Wildcard from "../../../Types/BaseDatabase/Wildcard";
import Dictionary from "../../../Types/Dictionary";
import { JSONObject } from "../../../Types/JSON";
import MetricFormulaConfigData from "../../../Types/Metrics/MetricFormulaConfigData";
import MetricQueryConfigData from "../../../Types/Metrics/MetricQueryConfigData";
import MetricsAggregationType from "../../../Types/Metrics/MetricsAggregationType";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import MonitorStepMetricViewConfigUtil from "../../../Types/Monitor/MonitorStepMetricViewConfigUtil";
import { SWARM_TASK_SERVICE_ATTRIBUTE } from "../../../Types/Monitor/MonitorStepDockerSwarmMonitor";
import { OPENSTACK_REGION_ATTRIBUTE } from "../../../Types/Monitor/MonitorStepOpenStackMonitor";
import MonitorType, {
  MonitorTypeHelper,
} from "../../../Types/Monitor/MonitorType";
import ObjectID from "../../../Types/ObjectID";
import RollingTime from "../../../Types/RollingTime/RollingTime";
import StorageSystem from "../../../Types/StorageArray/StorageSystem";
import MonitorStepMetricQueries, {
  MonitorStepMetricReads,
  StorageArrayResourceFilterScopes,
  VMwareResourceFilterAttributeKeys,
  XCP_NG_POOL_RESOURCE_ATTRIBUTE,
  XcpNgResourceFilterAttributeKeys,
  applyStorageArrayResourceFilters,
  applyVMwareResourceFilters,
  applyXcpNgResourceFilters,
  getXcpNgStepPoolIdentifier,
} from "../../../Utils/Monitor/MonitorStepMetricQueries";
import { SeededRandom, seededRandom } from "../../Helpers/SeededRandom";

/*
 * Issue #5759: a monitor's page charts what the monitor evaluates. A step's
 * queries are read the way the worker reads them, each with the filters the
 * monitor adds to it: the host, cluster or fleet it watches, and its
 * resource filters. (RustMonitorReadsGuard.test.ts holds the worker to it.)
 */

const queryOf: (data: {
  variable?: string;
  metricName?: string;
  attributes?: JSONObject;
  aggregation?: MetricsAggregationType;
}) => MetricQueryConfigData = (data: {
  variable?: string;
  metricName?: string;
  attributes?: JSONObject;
  aggregation?: MetricsAggregationType;
}): MetricQueryConfigData => {
  return {
    metricAliasData: {
      metricVariable: data.variable || "a",
      title: "CPU",
      description: "",
      legend: "",
      legendUnit: "",
    },
    metricQueryData: {
      filterData: {
        metricName: data.metricName || "a.metric",
        aggegationType: data.aggregation || MetricsAggregationType.Avg,
        ...(data.attributes ? { attributes: data.attributes } : {}),
      },
      groupByAttributeKeys: ["host.name"],
    },
    criticalThreshold: 95,
  } as unknown as MetricQueryConfigData;
};

const stepOf: (data: {
  stepKey: string;
  settings?: JSONObject;
  queryConfigs?: Array<MetricQueryConfigData>;
  formulaConfigs?: Array<MetricFormulaConfigData>;
  rollingTime?: RollingTime;
}) => MonitorStep = (data: {
  stepKey: string;
  settings?: JSONObject;
  queryConfigs?: Array<MetricQueryConfigData>;
  formulaConfigs?: Array<MetricFormulaConfigData>;
  rollingTime?: RollingTime;
}): MonitorStep => {
  const step: MonitorStep = new MonitorStep();

  step.data = {
    id: "step-1",
    monitorCriteria: { data: undefined },
    [data.stepKey]: {
      ...(data.settings || {}),
      rollingTime: data.rollingTime || RollingTime.Past5Minutes,
      metricViewConfig: {
        queryConfigs: data.queryConfigs || [queryOf({})],
        formulaConfigs: data.formulaConfigs || [],
      },
    },
  } as unknown as MonitorStep["data"];

  return step;
};

const readOf: (data: {
  monitorType: MonitorType;
  stepKey: string;
  settings?: JSONObject;
  query?: MetricQueryConfigData;
}) => Dictionary<unknown> | undefined = (data: {
  monitorType: MonitorType;
  stepKey: string;
  settings?: JSONObject;
  query?: MetricQueryConfigData;
}): Dictionary<unknown> | undefined => {
  const reads: MonitorStepMetricReads | null =
    MonitorStepMetricQueries.getReads({
      monitorType: data.monitorType,
      monitorStep: stepOf({
        stepKey: data.stepKey,
        settings: data.settings || {},
        queryConfigs: [data.query || queryOf({})],
      }),
    });

  return reads?.queryConfigs[0]?.metricQueryData.filterData
    .attributes as unknown as Dictionary<unknown> | undefined;
};

describe("which monitor types it reads", () => {
  test("every metric-backed monitor type, and nothing else", () => {
    expect(MonitorStepMetricQueries.getMonitorTypes().sort()).toEqual(
      MonitorTypeHelper.getMetricBackedMonitorTypes().sort(),
    );
  });

  test("each keeps its settings under a key the criteria UI reads queries from", () => {
    for (const monitorType of MonitorStepMetricQueries.getMonitorTypes()) {
      const stepKey: string | null =
        MonitorStepMetricQueries.getStepKey(monitorType);

      expect(stepKey).not.toBeNull();

      const step: MonitorStep = stepOf({ stepKey: stepKey! });

      // The same queries the criteria editor offers for the step.
      expect(
        MonitorStepMetricViewConfigUtil.getMetricViewConfig(step.data)
          ?.queryConfigs,
      ).toHaveLength(1);
    }
  });

  test("a type that is not metric-backed, or none, has no step key", () => {
    expect(MonitorStepMetricQueries.getStepKey(MonitorType.Logs)).toBeNull();
    expect(MonitorStepMetricQueries.getStepKey(MonitorType.Website)).toBeNull();
    expect(MonitorStepMetricQueries.getStepKey(undefined)).toBeNull();
    expect(MonitorStepMetricQueries.getStepKey(null)).toBeNull();
  });
});

describe("the filters each monitor type reads its queries with", () => {
  test("Metrics: the query's own filters, as written", () => {
    expect(
      readOf({
        monitorType: MonitorType.Metrics,
        stepKey: "metricMonitor",
        query: queryOf({ attributes: { state: "idle" } }),
      }),
    ).toEqual({ state: "idle" });

    expect(
      readOf({ monitorType: MonitorType.Metrics, stepKey: "metricMonitor" }),
    ).toBeUndefined();
  });

  test("Host: the host, as ingest stores its name", () => {
    expect(
      readOf({
        monitorType: MonitorType.Host,
        stepKey: "hostMonitor",
        settings: { hostIdentifier: "  Web-01 " },
      }),
    ).toEqual({ "resource.host.name": "web-01" });

    expect(
      readOf({ monitorType: MonitorType.Host, stepKey: "hostMonitor" }),
    ).toBeUndefined();
  });

  test.each([
    [MonitorType.Docker, "dockerMonitor", "docker"],
    [MonitorType.Podman, "podmanMonitor", "podman"],
  ])(
    "%s: the host, its runtime and the container filters",
    (monitorType: MonitorType, stepKey: string, runtime: string) => {
      expect(
        readOf({
          monitorType,
          stepKey,
          settings: {
            hostIdentifier: "Web-01",
            containerFilters: {
              containerName: "api",
              containerImage: "nginx:1.27",
            },
          },
        }),
      ).toEqual({
        "resource.host.name": "web-01",
        "resource.container.runtime": runtime,
        "resource.container.name": "api",
        "resource.container.image.name": "nginx:1.27",
      });

      // The runtime is always read, even with nothing else.
      expect(readOf({ monitorType, stepKey })).toEqual({
        "resource.container.runtime": runtime,
      });
    },
  );

  test("Kubernetes: the cluster and every resource filter, the workload by its kind", () => {
    expect(
      readOf({
        monitorType: MonitorType.Kubernetes,
        stepKey: "kubernetesMonitor",
        settings: {
          clusterIdentifier: " prod ",
          resourceFilters: {
            namespace: "payments",
            nodeName: "node-1",
            podName: "api-0",
            workloadType: "StatefulSet",
            workloadName: " api ",
          },
        },
      }),
    ).toEqual({
      "resource.k8s.cluster.name": "prod",
      "resource.k8s.namespace.name": "payments",
      "resource.k8s.node.name": "node-1",
      "resource.k8s.pod.name": "api-0",
      "resource.k8s.statefulset.name": "api",
    });

    // A workload named without a kind is a Deployment's.
    expect(
      readOf({
        monitorType: MonitorType.Kubernetes,
        stepKey: "kubernetesMonitor",
        settings: { resourceFilters: { workloadName: "web" } },
      }),
    ).toEqual({ "resource.k8s.deployment.name": "web" });

    /*
     * The worker says it read a query with nothing as an empty map, and the
     * query then carries no filters at all.
     */
    expect(
      MonitorStepMetricQueries.getReadAttributes({
        monitorType: MonitorType.Kubernetes,
        settings: {},
        queryConfig: queryOf({}),
      }),
    ).toEqual({});
    expect(
      readOf({
        monitorType: MonitorType.Kubernetes,
        stepKey: "kubernetesMonitor",
      }),
    ).toBeUndefined();
  });

  test("Proxmox: the cluster; a guest id wins, then a node name, then scope and id", () => {
    const read: (filters: JSONObject) => Dictionary<unknown> | undefined = (
      filters: JSONObject,
    ): Dictionary<unknown> | undefined => {
      return readOf({
        monitorType: MonitorType.Proxmox,
        stepKey: "proxmoxMonitor",
        settings: { clusterIdentifier: "pve", resourceFilters: filters },
      });
    };

    expect(
      read({ guestId: "qemu/100", nodeName: "pve1", scope: "storage" }),
    ).toEqual({ "resource.proxmox.cluster.name": "pve", id: "qemu/100" });
    expect(read({ nodeName: "pve1", scope: "storage", pveId: "x" })).toEqual({
      "resource.proxmox.cluster.name": "pve",
      "pve.scope": "node",
      "pve.id": "pve1",
    });
    expect(read({ scope: "guest", pveId: "100" })).toEqual({
      "resource.proxmox.cluster.name": "pve",
      "pve.scope": "guest",
      "pve.id": "100",
    });
    expect(read({})).toEqual({ "resource.proxmox.cluster.name": "pve" });
  });

  test("OpenStack: the cloud, the region, and each filter on the label its series spells it with", () => {
    expect(
      readOf({
        monitorType: MonitorType.OpenStack,
        stepKey: "openstackMonitor",
        settings: {
          cloudIdentifier: "prod",
          resourceFilters: {
            regionName: "RegionOne",
            availabilityZone: "nova",
            hypervisorName: "compute-1",
            projectId: "tenant-1",
          },
        },
        query: queryOf({ metricName: "openstack_nova_server_status" }),
      }),
    ).toEqual({
      "resource.openstack.cloud.name": "prod",
      [OPENSTACK_REGION_ATTRIBUTE]: "RegionOne",
      availability_zone: "nova",
      hypervisor_hostname: "compute-1",
      tenant_id: "tenant-1",
    });

    // What is worked out for an instance names its project in another way.
    expect(
      readOf({
        monitorType: MonitorType.OpenStack,
        stepKey: "openstackMonitor",
        settings: { resourceFilters: { projectId: "tenant-1" } },
        query: queryOf({ metricName: "openstack.instance.cpu.utilization" }),
      }),
    ).toEqual({ "openstack.project.id": "tenant-1" });

    // A series without those labels is narrowed by the region alone.
    expect(
      readOf({
        monitorType: MonitorType.OpenStack,
        stepKey: "openstackMonitor",
        settings: {
          cloudIdentifier: "prod",
          resourceFilters: { regionName: "RegionOne", projectId: "tenant-1" },
        },
        query: queryOf({ metricName: "openstack_nova_up" }),
      }),
    ).toEqual({
      "resource.openstack.cloud.name": "prod",
      [OPENSTACK_REGION_ATTRIBUTE]: "RegionOne",
    });
  });

  test("VMware: the vCenter and every inventory filter, trimmed; values that are not text are left out", () => {
    expect(
      readOf({
        monitorType: MonitorType.VMware,
        stepKey: "vmwareMonitor",
        settings: {
          vcenterIdentifier: "vc-1",
          resourceFilters: {
            datacenterName: " DC1 ",
            clusterName: "C1",
            hostName: "esx-01",
            vmName: "",
            datastoreName: 7 as unknown as string,
            resourcePoolPath: "/DC1/host/C1/Resources/pool",
          },
        },
      }),
    ).toEqual({
      "resource.vmware.vcenter.name": "vc-1",
      "resource.vcenter.datacenter.name": "DC1",
      "resource.vcenter.cluster.name": "C1",
      "resource.vcenter.host.name": "esx-01",
      "resource.vcenter.resource_pool.inventory_path":
        "/DC1/host/C1/Resources/pool",
    });
  });

  test("Ceph: the cluster, an OSD's daemon and a pool's id", () => {
    expect(
      readOf({
        monitorType: MonitorType.Ceph,
        stepKey: "cephMonitor",
        settings: {
          clusterIdentifier: "ceph-1",
          resourceFilters: { osdId: "osd.3", poolId: "2" },
        },
      }),
    ).toEqual({
      "resource.ceph.cluster.name": "ceph-1",
      ceph_daemon: "osd.3",
      pool_id: "2",
    });
  });

  test("Storage Array: the array, and each object filter on its platform's label", () => {
    expect(
      readOf({
        monitorType: MonitorType.StorageArray,
        stepKey: "storageArrayMonitor",
        settings: {
          arrayIdentifier: "array-1",
          storageSystem: StorageSystem.PureStorageFlashBlade,
          resourceFilters: { componentName: "CH1.FM1", hostName: "esx-1" },
        },
      }),
    ).toEqual({
      "resource.storage.array.name": "array-1",
      name: "CH1.FM1",
      host: "esx-1",
    });
  });

  test("Storage Array: of two filters on one label, the one for the metric's own kind of object counts", () => {
    const read: (metricName: string) => Dictionary<unknown> | undefined = (
      metricName: string,
    ): Dictionary<unknown> | undefined => {
      return readOf({
        monitorType: MonitorType.StorageArray,
        stepKey: "storageArrayMonitor",
        settings: {
          storageSystem: StorageSystem.PureStorageFlashArray,
          resourceFilters: { volumeName: "db::data", podName: "db" },
        },
        query: queryOf({ metricName }),
      });
    };

    expect(read("purefa_volume_performance_latency_usec")).toEqual({
      name: "db::data",
    });
    expect(read("purefa_pod_space_bytes")).toEqual({ name: "db" });
    // Nobody can tell whose metric this is: the later filter.
    expect(read("a.metric")).toEqual({ name: "db" });
  });

  test("Storage Array: a monitor of every array reads each metric by the labels of its own platform", () => {
    const read: (metricName: string) => Dictionary<unknown> | undefined = (
      metricName: string,
    ): Dictionary<unknown> | undefined => {
      return readOf({
        monitorType: MonitorType.StorageArray,
        stepKey: "storageArrayMonitor",
        settings: {
          resourceFilters: { volumeName: "data", componentName: "node-1" },
        },
        query: queryOf({ metricName }),
      });
    };

    expect(read("netapp_volume_size_available")).toEqual({
      volume: "data",
      node: "node-1",
    });
    expect(read("purefa_volume_space_bytes")).toEqual({
      name: "data",
      component_name: "node-1",
    });
  });

  test("XCP-ng: the pool by its UUID as ingest stores it, never its name, and each filter on its datapoint attribute", () => {
    expect(
      readOf({
        monitorType: MonitorType.XcpNg,
        stepKey: "xcpNgMonitor",
        settings: {
          poolIdentifier: " 1E8B7C4A-3F2D-4B6E-9A1C-0D5E7F9B2A3C ",
          resourceFilters: {
            scope: "VM",
            xcpNgId: "B1B2C3D4-0000-4000-8000-000000000011",
            hostName: " XCP-Host-01 ",
          },
        },
      }),
    ).toEqual({
      "resource.xcp_ng.pool.id": "1e8b7c4a-3f2d-4b6e-9a1c-0d5e7f9b2a3c",
      "xcp_ng.scope": "vm",
      "xcp_ng.id": "b1b2c3d4-0000-4000-8000-000000000011",
      // Xen Orchestra's name for the host, kept as it wrote it.
      host_name: "XCP-Host-01",
    });

    // A query's own filter on the pool's name stays the query's.
    expect(
      readOf({
        monitorType: MonitorType.XcpNg,
        stepKey: "xcpNgMonitor",
        settings: { poolIdentifier: "1e8b7c4a-3f2d-4b6e-9a1c-0d5e7f9b2a3c" },
        query: queryOf({
          attributes: { "resource.xcp_ng.pool.name": "Production" },
        }),
      }),
    ).toEqual({
      "resource.xcp_ng.pool.name": "Production",
      "resource.xcp_ng.pool.id": "1e8b7c4a-3f2d-4b6e-9a1c-0d5e7f9b2a3c",
    });

    // No pool and no filters: read with nothing, as the worker reads it.
    expect(
      readOf({
        monitorType: MonitorType.XcpNg,
        stepKey: "xcpNgMonitor",
        settings: { poolIdentifier: 42, resourceFilters: { hostName: 7 } },
      }),
    ).toBeUndefined();
  });

  test("IoT: the fleet whatever its case, the device and its type; a saved scope is ignored", () => {
    expect(
      readOf({
        monitorType: MonitorType.IoTDevice,
        stepKey: "iotMonitor",
        settings: {
          fleetIdentifier: " Ware*house ",
          resourceFilters: {
            scope: "device",
            deviceId: "sensor-1",
            deviceType: "thermometer",
          },
        },
      }),
    ).toEqual({
      // Matched literally: a "*" in a fleet's name is not a wildcard.
      "resource.iot.fleet.name": new Wildcard<string>(["Ware\\*house"]),
      "device.id": "sensor-1",
      "iot.device.type": "thermometer",
    });

    expect(
      readOf({ monitorType: MonitorType.IoTDevice, stepKey: "iotMonitor" }),
    ).toBeUndefined();
  });

  test("Docker Swarm: the cluster, the image with or without its digest, and tasks only", () => {
    const read: Dictionary<unknown> | undefined = readOf({
      monitorType: MonitorType.DockerSwarm,
      stepKey: "dockerSwarmMonitor",
      settings: {
        clusterIdentifier: "swarm-1",
        resourceFilters: {
          containerName: "web.1.abc",
          containerImage: "nginx",
          nodeName: "node-1",
          tasksOnly: true,
        },
      },
    });

    expect(read).toEqual({
      "resource.docker.swarm.cluster.name": "swarm-1",
      "resource.container.name": "web.1.abc",
      "resource.container.image.name": new Wildcard<string>([
        "nginx",
        "nginx@*",
        "nginx:latest",
        "nginx:latest@*",
      ]),
      "resource.docker.swarm.node.name": "node-1",
      [SWARM_TASK_SERVICE_ATTRIBUTE]: new NotNull(),
    });

    // A named service scopes to tasks already.
    expect(
      readOf({
        monitorType: MonitorType.DockerSwarm,
        stepKey: "dockerSwarmMonitor",
        settings: {
          resourceFilters: { serviceName: "shop_web", tasksOnly: true },
        },
      }),
    ).toEqual({ "resource.docker.swarm.service.name": "shop_web" });

    // Tasks only, and nothing else.
    expect(
      readOf({
        monitorType: MonitorType.DockerSwarm,
        stepKey: "dockerSwarmMonitor",
        settings: { resourceFilters: { tasksOnly: true } },
      }),
    ).toEqual({ [SWARM_TASK_SERVICE_ATTRIBUTE]: new NotNull() });

    expect(
      readOf({
        monitorType: MonitorType.DockerSwarm,
        stepKey: "dockerSwarmMonitor",
      }),
    ).toBeUndefined();
  });

  test("a query's own filters stay, and the monitor's win where they name the same attribute", () => {
    expect(
      readOf({
        monitorType: MonitorType.Host,
        stepKey: "hostMonitor",
        settings: { hostIdentifier: "web-01" },
        query: queryOf({
          attributes: { state: "used", "resource.host.name": "other" },
        }),
      }),
    ).toEqual({ state: "used", "resource.host.name": "web-01" });
  });
});

describe("the step's queries as the monitor reads them", () => {
  test("each query reads with the monitor's filters; everything else about it is kept", () => {
    const query: MetricQueryConfigData = queryOf({
      variable: "b",
      metricName: "pve_memory_usage_bytes",
      attributes: { "pve.scope": "node" },
      aggregation: MetricsAggregationType.Max,
    });

    const reads: MonitorStepMetricReads = MonitorStepMetricQueries.getReads({
      monitorType: MonitorType.Proxmox,
      monitorStep: stepOf({
        stepKey: "proxmoxMonitor",
        settings: { clusterIdentifier: "pve" },
        queryConfigs: [query],
        rollingTime: RollingTime.Past15Minutes,
      }),
    })!;

    expect(reads.queryConfigs).toEqual([
      {
        ...query,
        metricQueryData: {
          ...query.metricQueryData,
          filterData: {
            ...query.metricQueryData.filterData,
            attributes: {
              "pve.scope": "node",
              "resource.proxmox.cluster.name": "pve",
            },
          },
        },
      },
    ]);
    expect(reads.rollingTime).toBe(RollingTime.Past15Minutes);
    expect(reads.aggregatesWholeWindow).toBe(false);
    expect(reads.telemetryServiceIds).toEqual([]);
  });

  test("a metric is read by the name it is stored under, whatever case the step names it in", () => {
    const read: (metricName: string) => MetricQueryConfigData = (
      metricName: string,
    ): MetricQueryConfigData => {
      return MonitorStepMetricQueries.getReads({
        monitorType: MonitorType.StorageArray,
        monitorStep: stepOf({
          stepKey: "storageArrayMonitor",
          settings: {
            storageSystem: StorageSystem.DellPowerStore,
            resourceFilters: { componentName: "Drive_0_0_7" },
          },
          queryConfigs: [queryOf({ metricName })],
        }),
      })!.queryConfigs[0]!;
    };

    // As Dell's exporter writes it, which a monitor saved earlier holds.
    expect(read("powerstore_hardware_Drive_state")).toEqual(
      read("powerstore_hardware_drive_state"),
    );
    expect(
      read("powerstore_hardware_Drive_state").metricQueryData.filterData,
    ).toMatchObject({
      metricName: "powerstore_hardware_drive_state",
      attributes: { name: "Drive_0_0_7" },
    });
    // What a monitor's script captures is stored as the script names it.
    expect(
      read("custom.monitor.checkoutLatency").metricQueryData.filterData,
    ).toMatchObject({ metricName: "custom.monitor.checkoutLatency" });
  });

  test("a query read with nothing carries no attributes at all", () => {
    const reads: MonitorStepMetricReads = MonitorStepMetricQueries.getReads({
      monitorType: MonitorType.Metrics,
      monitorStep: stepOf({
        stepKey: "metricMonitor",
        queryConfigs: [queryOf({ attributes: {} })],
      }),
    })!;

    expect(
      Object.keys(reads.queryConfigs[0]!.metricQueryData.filterData),
    ).not.toContain("attributes");
  });

  test("the step it was handed is left as it was", () => {
    const step: MonitorStep = stepOf({
      stepKey: "kubernetesMonitor",
      settings: { clusterIdentifier: "prod" },
      queryConfigs: [queryOf({ attributes: { phase: "Running" } })],
    });
    const before: string = JSON.stringify(step.data);

    MonitorStepMetricQueries.getReads({
      monitorType: MonitorType.Kubernetes,
      monitorStep: step,
    });

    expect(JSON.stringify(step.data)).toBe(before);
  });

  test("a Metrics step says it reads its whole window, and the services it is scoped to", () => {
    const step: MonitorStep = stepOf({
      stepKey: "metricMonitor",
      settings: {
        aggregatesWholeWindow: true,
        telemetryServiceIds: ["service-1", "", null] as unknown as JSONObject,
      },
    });

    const reads: MonitorStepMetricReads = MonitorStepMetricQueries.getReads({
      monitorType: MonitorType.Metrics,
      monitorStep: step,
    })!;

    expect(reads.aggregatesWholeWindow).toBe(true);
    expect(reads.telemetryServiceIds).toEqual(["service-1"]);

    // Only a Metrics step can read its window whole.
    expect(
      MonitorStepMetricQueries.getReads({
        monitorType: MonitorType.Host,
        monitorStep: stepOf({
          stepKey: "hostMonitor",
          settings: { aggregatesWholeWindow: true },
        }),
      })!.aggregatesWholeWindow,
    ).toBe(false);
  });

  test("settings under another type's key, or none, read as nothing", () => {
    expect(
      MonitorStepMetricQueries.getReads({
        monitorType: MonitorType.Host,
        monitorStep: stepOf({ stepKey: "dockerMonitor" }),
      }),
    ).toBeNull();
    expect(
      MonitorStepMetricQueries.getReads({
        monitorType: MonitorType.Logs,
        monitorStep: stepOf({ stepKey: "logMonitor" }),
      }),
    ).toBeNull();
    expect(
      MonitorStepMetricQueries.getReads({
        monitorType: MonitorType.Host,
        monitorStep: undefined,
      }),
    ).toBeNull();

    const arrayStep: MonitorStep = new MonitorStep();
    arrayStep.data = {
      hostMonitor: [],
    } as unknown as MonitorStep["data"];

    expect(
      MonitorStepMetricQueries.getReads({
        monitorType: MonitorType.Host,
        monitorStep: arrayStep,
      }),
    ).toBeNull();
  });

  test("a step stored without its queries, or with broken ones, reads as no queries", () => {
    const step: MonitorStep = new MonitorStep();
    step.data = {
      hostMonitor: {
        hostIdentifier: "web-01",
        metricViewConfig: {
          queryConfigs: [null, "x", queryOf({})],
          formulaConfigs: null,
        },
      },
    } as unknown as MonitorStep["data"];

    const reads: MonitorStepMetricReads = MonitorStepMetricQueries.getReads({
      monitorType: MonitorType.Host,
      monitorStep: step,
    })!;

    expect(reads.queryConfigs).toHaveLength(1);
    expect(reads.formulaConfigs).toEqual([]);
    expect(reads.rollingTime).toBe(RollingTime.Past1Minute);

    const empty: MonitorStep = new MonitorStep();
    empty.data = {
      proxmoxMonitor: { clusterIdentifier: "pve" },
    } as unknown as MonitorStep["data"];

    expect(
      MonitorStepMetricQueries.getReads({
        monitorType: MonitorType.Proxmox,
        monitorStep: empty,
      }),
    ).toEqual({
      queryConfigs: [],
      formulaConfigs: [],
      rollingTime: RollingTime.Past1Minute,
      aggregatesWholeWindow: false,
      telemetryServiceIds: [],
    });
  });
});

describe("how long a stretch each value the monitor compares covers", () => {
  test.each([
    [RollingTime.Past1Minute, AggregationInterval.Minute],
    [RollingTime.Past5Minutes, AggregationInterval.Minute],
    [RollingTime.Past3Hours, AggregationInterval.Minute],
    [RollingTime.Past6Hours, AggregationInterval.FiveMinutes],
    [RollingTime.Past12Hours, AggregationInterval.FiveMinutes],
    [RollingTime.Past1Hours, AggregationInterval.FifteenMinutes],
    [RollingTime.Past2Days, AggregationInterval.ThirtyMinutes],
    [RollingTime.Past7Days, AggregationInterval.Hour],
    [RollingTime.Past30Days, AggregationInterval.Day],
  ])(
    "a window of %s is read a %s at a time",
    (rollingTime: RollingTime, interval: AggregationInterval) => {
      expect(
        MonitorStepMetricQueries.getEvaluationInterval({
          rollingTime,
          aggregatesWholeWindow: false,
        }),
      ).toBe(interval);
    },
  );

  test("a window read whole is one value", () => {
    expect(
      MonitorStepMetricQueries.getEvaluationInterval({
        rollingTime: RollingTime.Past15Minutes,
        aggregatesWholeWindow: true,
      }),
    ).toBe(AggregationInterval.Total);
  });
});

describe("the shared filter maps (moved from the worker)", () => {
  test("VMware maps every filter the step offers", () => {
    expect(Object.keys(VMwareResourceFilterAttributeKeys).sort()).toEqual(
      [
        "clusterName",
        "datacenterName",
        "datastoreName",
        "hostName",
        "resourcePoolPath",
        "vmName",
      ].sort(),
    );

    const attributes: Dictionary<string> = {};
    applyVMwareResourceFilters({ attributes, resourceFilters: undefined });
    expect(attributes).toEqual({});
  });

  test("Storage Array leaves the attributes alone without filters", () => {
    expect(Object.keys(StorageArrayResourceFilterScopes)).toHaveLength(6);

    const attributes: Dictionary<string> = { kept: "yes" };
    applyStorageArrayResourceFilters({
      attributes,
      resourceFilters: "volume" as unknown as undefined,
      storageSystem: undefined,
      metricName: "purefa_volume_space_bytes",
    });
    expect(attributes).toEqual({ kept: "yes" });
  });
});

describe("XCP-ng's shared pieces (the worker reads them too)", () => {
  test("the pool is read on the resource attribute the XCP-ng Agent stamps", () => {
    expect(XCP_NG_POOL_RESOURCE_ATTRIBUTE).toBe("resource.xcp_ng.pool.id");
  });

  test("a step's pool is its UUID trimmed and lower-cased; anything not text is no pool", () => {
    expect(
      getXcpNgStepPoolIdentifier(" 1E8B7C4A-3F2D-4B6E-9A1C-0D5E7F9B2A3C "),
    ).toBe("1e8b7c4a-3f2d-4b6e-9a1c-0d5e7f9b2a3c");
    for (const notText of [undefined, null, 42, true, {}, ["a"]]) {
      expect(getXcpNgStepPoolIdentifier(notText)).toBe("");
    }
    expect(getXcpNgStepPoolIdentifier("   ")).toBe("");
  });

  test("every filter the step offers maps to the datapoint attribute ingest stamps", () => {
    expect(XcpNgResourceFilterAttributeKeys).toEqual({
      scope: "xcp_ng.scope",
      xcpNgId: "xcp_ng.id",
      hostName: "host_name",
    });
  });

  test("no filters, or filters that are not an object, leave the attributes alone", () => {
    for (const resourceFilters of [undefined, "vm", 42]) {
      const attributes: Dictionary<string> = { kept: "yes" };
      applyXcpNgResourceFilters({
        attributes,
        resourceFilters: resourceFilters as unknown as undefined,
      });
      expect(attributes).toEqual({ kept: "yes" });
    }
  });
});

describe("whatever a step holds (seeded)", () => {
  const ALPHABET: Array<string> = ["a", "b", "-", "1", "_", "Z", ".", "x"];

  const textOf: (random: SeededRandom) => string = (
    random: SeededRandom,
  ): string => {
    let text: string = "";
    const length: number = 1 + random(8);
    for (let index: number = 0; index < length; index++) {
      text += ALPHABET[random(ALPHABET.length)];
    }
    return text;
  };

  test("every query keeps its own filters unless the monitor names the same attribute, and nothing is changed in place", () => {
    const random: SeededRandom = seededRandom(5759);

    for (let round: number = 0; round < 400; round++) {
      const monitorType: MonitorType =
        MonitorStepMetricQueries.getMonitorTypes()[
          random(MonitorStepMetricQueries.getMonitorTypes().length)
        ]!;
      const stepKey: string = MonitorStepMetricQueries.getStepKey(monitorType)!;

      const ownAttributes: JSONObject = {};
      const ownCount: number = random(4);
      for (let index: number = 0; index < ownCount; index++) {
        ownAttributes[`own.${textOf(random)}`] = textOf(random);
      }

      const settings: JSONObject = {
        hostIdentifier: textOf(random),
        clusterIdentifier: textOf(random),
        cloudIdentifier: textOf(random),
        vcenterIdentifier: textOf(random),
        arrayIdentifier: textOf(random),
        fleetIdentifier: textOf(random),
        poolIdentifier: textOf(random),
      };

      const step: MonitorStep = stepOf({
        stepKey,
        settings,
        queryConfigs: [queryOf({ attributes: ownAttributes })],
      });
      const before: string = JSON.stringify(step.data);

      const reads: MonitorStepMetricReads = MonitorStepMetricQueries.getReads({
        monitorType,
        monitorStep: step,
      })!;

      const attributes: Dictionary<unknown> =
        (reads.queryConfigs[0]!.metricQueryData.filterData
          .attributes as unknown as Dictionary<unknown>) || {};

      for (const key of Object.keys(ownAttributes)) {
        expect(attributes[key]).toBe(ownAttributes[key]);
      }

      // Every non-Metrics type names the resource it watches.
      if (monitorType !== MonitorType.Metrics) {
        expect(Object.keys(attributes).length).toBeGreaterThan(
          Object.keys(ownAttributes).length,
        );
      }

      expect(JSON.stringify(step.data)).toBe(before);
    }
  });
});

/*
 * Issue #6264: a step form's chart reads the queries it edits as the
 * monitor reads them, one for one, so the query editor and the chart stay
 * lined up while what is saved stays as written.
 */
describe("a step form's queries as the monitor reads them, one for one", () => {
  test("each query of the settings, in order, with the monitor's filters", () => {
    const first: MetricQueryConfigData = queryOf({
      variable: "a",
      metricName: "pve_cpu_usage_ratio",
    });
    const second: MetricQueryConfigData = queryOf({
      variable: "b",
      metricName: "pve_memory_usage_bytes",
      attributes: { "pve.scope": "node" },
    });

    const charted: Array<MetricQueryConfigData> =
      MonitorStepMetricQueries.getReadQueryConfigs({
        monitorType: MonitorType.Proxmox,
        settings: {
          clusterIdentifier: "pve-prod",
          resourceFilters: { guestId: "qemu/100" },
          metricViewConfig: {
            queryConfigs: [first, second],
            formulaConfigs: [],
          },
        } as never,
      });

    expect(
      charted.map((query: MetricQueryConfigData) => {
        return query.metricQueryData.filterData.attributes;
      }),
    ).toEqual([
      { "resource.proxmox.cluster.name": "pve-prod", id: "qemu/100" },
      {
        "pve.scope": "node",
        "resource.proxmox.cluster.name": "pve-prod",
        id: "qemu/100",
      },
    ]);
    expect(
      charted.map((query: MetricQueryConfigData) => {
        return query.metricAliasData?.metricVariable;
      }),
    ).toEqual(["a", "b"]);
    // Everything but the filters is the query's own.
    expect(charted[1]!.criticalThreshold).toBe(95);
    expect(charted[1]!.metricQueryData.groupByAttributeKeys).toEqual([
      "host.name",
    ]);
  });

  test("the same queries getReads charts, for a step with nothing broken in it", () => {
    for (const monitorType of MonitorStepMetricQueries.getMonitorTypes()) {
      const step: MonitorStep = stepOf({
        stepKey: MonitorStepMetricQueries.getStepKey(monitorType)!,
        settings: {
          hostIdentifier: "Web-01",
          clusterIdentifier: "prod",
          cloudIdentifier: "cloud",
          vcenterIdentifier: "vc",
          arrayIdentifier: "array",
          fleetIdentifier: "Sensors",
        },
        queryConfigs: [
          queryOf({ variable: "a" }),
          queryOf({ variable: "b", attributes: { "own.key": "x" } }),
        ],
      });

      expect(
        MonitorStepMetricQueries.getReadQueryConfigs({
          monitorType: monitorType,
          settings: MonitorStepMetricQueries.getSettings({
            monitorType: monitorType,
            monitorStep: step,
          }),
        }),
      ).toEqual(
        MonitorStepMetricQueries.getReads({
          monitorType: monitorType,
          monitorStep: step,
        })!.queryConfigs,
      );
    }
  });

  test("what is not a query stays where it is, so the list lines up with the editor's", () => {
    const query: MetricQueryConfigData = queryOf({});

    const charted: Array<MetricQueryConfigData> =
      MonitorStepMetricQueries.getReadQueryConfigs({
        monitorType: MonitorType.Host,
        settings: {
          hostIdentifier: "web-01",
          metricViewConfig: {
            queryConfigs: [null, query, "broken"] as never,
            formulaConfigs: [],
          },
        } as never,
      });

    expect(charted).toHaveLength(3);
    expect(charted[0]).toBeNull();
    expect(charted[2]).toBe("broken");
    expect(charted[1]!.metricQueryData.filterData.attributes).toEqual({
      "resource.host.name": "web-01",
    });
  });

  test("queries handed in are read in place of the settings' own", () => {
    const handedIn: MetricQueryConfigData = queryOf({ metricName: "other" });

    const charted: Array<MetricQueryConfigData> =
      MonitorStepMetricQueries.getReadQueryConfigs({
        monitorType: MonitorType.Ceph,
        settings: {
          clusterIdentifier: "ceph-1",
          metricViewConfig: {
            queryConfigs: [queryOf({}), queryOf({})],
            formulaConfigs: [],
          },
        } as never,
        queryConfigs: [handedIn],
      });

    expect(charted).toHaveLength(1);
    expect(charted[0]!.metricQueryData.filterData.metricName).toBe("other");
    expect(charted[0]!.metricQueryData.filterData.attributes).toEqual({
      "resource.ceph.cluster.name": "ceph-1",
    });
  });

  test("no settings, no queries, or a type it cannot read", () => {
    const query: MetricQueryConfigData = queryOf({ attributes: { a: "b" } });

    expect(
      MonitorStepMetricQueries.getReadQueryConfigs({
        monitorType: MonitorType.Host,
        settings: undefined,
      }),
    ).toEqual([]);
    expect(
      MonitorStepMetricQueries.getReadQueryConfigs({
        monitorType: MonitorType.Host,
        settings: { metricViewConfig: { queryConfigs: "x" } } as never,
      }),
    ).toEqual([]);
    // Without settings the queries are as handed in.
    expect(
      MonitorStepMetricQueries.getReadQueryConfigs({
        monitorType: MonitorType.Host,
        settings: null,
        queryConfigs: [query],
      })[0],
    ).toBe(query);
    // A type that is not metric-backed reads every query with nothing.
    expect(
      Object.keys(
        MonitorStepMetricQueries.getReadQueryConfigs({
          monitorType: MonitorType.Website,
          settings: { metricViewConfig: { queryConfigs: [query] } } as never,
        })[0]!.metricQueryData.filterData,
      ),
    ).not.toContain("attributes");
  });

  test("an empty filter map is read as none, as the worker reads it", () => {
    const charted: Array<MetricQueryConfigData> =
      MonitorStepMetricQueries.getReadQueryConfigs({
        monitorType: MonitorType.Kubernetes,
        settings: {
          clusterIdentifier: "",
          metricViewConfig: {
            queryConfigs: [queryOf({ attributes: {} })],
            formulaConfigs: [],
          },
        } as never,
      });

    expect(Object.keys(charted[0]!.metricQueryData.filterData)).not.toContain(
      "attributes",
    );
  });

  test("operator-valued scopes are the worker's own operators", () => {
    const [iot] = MonitorStepMetricQueries.getReadQueryConfigs({
      monitorType: MonitorType.IoTDevice,
      settings: {
        fleetIdentifier: " Warehouse*1 ",
        metricViewConfig: { queryConfigs: [queryOf({})], formulaConfigs: [] },
      } as never,
    });
    const [swarm] = MonitorStepMetricQueries.getReadQueryConfigs({
      monitorType: MonitorType.DockerSwarm,
      settings: {
        clusterIdentifier: "swarm",
        resourceFilters: { tasksOnly: true },
        metricViewConfig: { queryConfigs: [queryOf({})], formulaConfigs: [] },
      } as never,
    });

    const fleet: unknown = (
      iot!.metricQueryData.filterData.attributes as Dictionary<unknown>
    )["resource.iot.fleet.name"];
    expect(fleet).toBeInstanceOf(Wildcard);
    // Trimmed, and matched as written: its own "*" is no wildcard.
    expect((fleet as Wildcard<string>).values).toEqual(["Warehouse\\*1"]);
    expect(
      (swarm!.metricQueryData.filterData.attributes as Dictionary<unknown>)[
        SWARM_TASK_SERVICE_ATTRIBUTE
      ],
    ).toBeInstanceOf(NotNull);
  });

  test("the settings and their queries are left as they were (seeded)", () => {
    const random: SeededRandom = seededRandom(6264);

    for (let round: number = 0; round < 200; round++) {
      const monitorType: MonitorType =
        MonitorStepMetricQueries.getMonitorTypes()[
          random(MonitorStepMetricQueries.getMonitorTypes().length)
        ]!;
      const queryConfigs: Array<MetricQueryConfigData> = [];
      const count: number = random(4);
      for (let index: number = 0; index < count; index++) {
        queryConfigs.push(
          queryOf({
            variable: String.fromCharCode(97 + index),
            ...(random(2) === 0
              ? {}
              : { attributes: { [`own.${index}`]: `${round}` } }),
          }),
        );
      }
      const settings: JSONObject = {
        hostIdentifier: `host-${random(5)}`,
        clusterIdentifier: `cluster-${random(5)}`,
        fleetIdentifier: `fleet-${random(5)}`,
        metricViewConfig: { queryConfigs, formulaConfigs: [] },
      } as unknown as JSONObject;
      const before: string = JSON.stringify(settings);

      const charted: Array<MetricQueryConfigData> =
        MonitorStepMetricQueries.getReadQueryConfigs({
          monitorType: monitorType,
          settings: settings as never,
        });

      expect(charted).toHaveLength(count);
      charted.forEach((query: MetricQueryConfigData, index: number) => {
        // Never the editor's own object: a change to one is not the other.
        expect(query).not.toBe(queryConfigs[index]);
        expect(query.metricAliasData?.metricVariable).toBe(
          queryConfigs[index]!.metricAliasData?.metricVariable,
        );
      });
      expect(JSON.stringify(settings)).toBe(before);
    }
  });
});

/*
 * Issue #6266: a Metrics monitor limited to some services reads every query
 * for those services only, so each of its read queries carries them, and a
 * chart of them shows those services' series only.
 */
describe("the services each query is read for", () => {
  const SERVICES: Array<string> = [
    "44444444-4444-4444-8444-444444444444",
    "55555555-5555-4555-8555-555555555555",
  ];

  const servicesOf: (query: MetricQueryConfigData | undefined) => unknown = (
    query: MetricQueryConfigData | undefined,
  ): unknown => {
    return query?.metricQueryData.filterData.telemetryServiceIds;
  };

  test("a Metrics step's services, on every one of its queries", () => {
    const reads: MonitorStepMetricReads = MonitorStepMetricQueries.getReads({
      monitorType: MonitorType.Metrics,
      monitorStep: stepOf({
        stepKey: "metricMonitor",
        settings: { telemetryServiceIds: SERVICES as never },
        queryConfigs: [
          queryOf({ variable: "a" }),
          queryOf({ variable: "b", attributes: { "own.key": "x" } }),
        ],
      }),
    })!;

    expect(reads.queryConfigs.map(servicesOf)).toEqual([SERVICES, SERVICES]);
    expect(reads.telemetryServiceIds).toEqual(SERVICES);
    // Its own filters with them, as the worker reads them.
    expect(
      reads.queryConfigs[1]!.metricQueryData.filterData.attributes,
    ).toEqual({ "own.key": "x" });
  });

  test("ObjectIDs as their ids, each once, as the step stores them", () => {
    const [query] = MonitorStepMetricQueries.getReadQueryConfigs({
      monitorType: MonitorType.Metrics,
      settings: {
        telemetryServiceIds: [
          new ObjectID(SERVICES[0]!),
          SERVICES[0],
          "",
        ] as never,
        metricViewConfig: { queryConfigs: [queryOf({})], formulaConfigs: [] },
      } as never,
    });

    expect(servicesOf(query)).toEqual([SERVICES[0]]);
  });

  test("a Metrics step read for every service: no service filter at all", () => {
    for (const telemetryServiceIds of [undefined, [], null]) {
      const [query] = MonitorStepMetricQueries.getReadQueryConfigs({
        monitorType: MonitorType.Metrics,
        settings: {
          ...(telemetryServiceIds !== undefined
            ? { telemetryServiceIds: telemetryServiceIds }
            : {}),
          metricViewConfig: {
            queryConfigs: [queryOf({})],
            formulaConfigs: [],
          },
        } as never,
      });

      expect(Object.keys(query!.metricQueryData.filterData)).not.toContain(
        "telemetryServiceIds",
      );
    }
  });

  test("a filter a query was saved with by other means is read as the worker reads it", () => {
    const saved: MetricQueryConfigData = {
      ...queryOf({}),
      metricQueryData: {
        ...queryOf({}).metricQueryData,
        filterData: {
          ...queryOf({}).metricQueryData.filterData,
          telemetryServiceIds: ["someone-else"],
        } as never,
      },
    };

    // A Metrics step: the step's services, not the query's.
    expect(
      servicesOf(
        MonitorStepMetricQueries.getReadQueryConfigs({
          monitorType: MonitorType.Metrics,
          settings: {
            telemetryServiceIds: SERVICES as never,
            metricViewConfig: { queryConfigs: [saved], formulaConfigs: [] },
          } as never,
        })[0],
      ),
    ).toEqual(SERVICES);

    // Any other type reads every service: none.
    for (const monitorType of MonitorStepMetricQueries.getMonitorTypes()) {
      if (monitorType === MonitorType.Metrics) {
        continue;
      }

      const [query] = MonitorStepMetricQueries.getReadQueryConfigs({
        monitorType: monitorType,
        settings: {
          clusterIdentifier: "prod",
          hostIdentifier: "web-01",
          telemetryServiceIds: SERVICES as never,
          metricViewConfig: { queryConfigs: [saved], formulaConfigs: [] },
        } as never,
      });

      expect(Object.keys(query!.metricQueryData.filterData)).not.toContain(
        "telemetryServiceIds",
      );
    }
  });

  test("only a Metrics step reads for some services", () => {
    for (const monitorType of MonitorStepMetricQueries.getMonitorTypes()) {
      expect(
        MonitorStepMetricQueries.getReadServiceIds({
          monitorType: monitorType,
          settings: { telemetryServiceIds: SERVICES } as never,
        }),
      ).toEqual(monitorType === MonitorType.Metrics ? SERVICES : []);
    }

    expect(
      MonitorStepMetricQueries.getReadServiceIds({
        monitorType: MonitorType.Metrics,
        settings: undefined,
      }),
    ).toEqual([]);
  });
});
