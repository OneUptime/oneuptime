import { describe, expect, test } from "@jest/globals";
import { CloudProvider } from "../../../../Types/Cloud/CloudPlatform";
import {
  AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE,
  AZURE_MONITOR_RESOURCE_ID_ATTRIBUTE,
  CLOUD_ACCOUNT_ID_ATTRIBUTE,
  CLOUD_REGION_ATTRIBUTE,
  GCP_RESOURCE_TYPE_ATTRIBUTE,
} from "../../../../Types/Cloud/CloudMonitoredResource";
import { DATABASE_SERVER_ID_SCOPE_ATTRIBUTE } from "../../../../Types/Monitor/DatabaseAlertTemplates";
import { KUBERNETES_CLUSTER_NAME_LOG_ATTRIBUTE } from "../../../../Types/Monitor/KubernetesEventAlertTemplates";
import MetricQueryConfigData from "../../../../Types/Metrics/MetricQueryConfigData";
import MonitorStep from "../../../../Types/Monitor/MonitorStep";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import FleetAlertPolicyBuilder, {
  FleetScopeDefinition,
} from "../../../../Types/Monitor/Recommendation/FleetAlertPolicyBuilder";
import MonitorRecommendationCatalog from "../../../../Types/Monitor/Recommendation/MonitorRecommendationCatalog";
import { MonitorRecommendationCreatePlanItem } from "../../../../Types/Monitor/Recommendation/MonitorRecommendationCreateUtil";
import {
  MonitorRecommendation,
  MonitorRecommendationArgs,
  MonitorRecommendationNotificationMode,
  MonitorRecommendationResourceType,
} from "../../../../Types/Monitor/Recommendation/MonitorRecommendationTypes";
import MonitorRecommendationUtil, {
  MonitorRecommendationFingerprint,
} from "../../../../Types/Monitor/Recommendation/MonitorRecommendationUtil";
import ObjectID from "../../../../Types/ObjectID";
import {
  buildAbsentEntitySeries,
  getEntityAbsenceGroupByKey,
} from "../../../../Server/Utils/Monitor/HostAbsenceSeries";
import Dictionary from "../../../../Types/Dictionary";
import MetricSeriesResult from "../../../../Types/Monitor/MetricMonitor/MetricSeriesResult";

const BASE_ARGS: Omit<
  MonitorRecommendationArgs,
  "resourceIdentifier" | "monitorName"
> = {
  onlineMonitorStatusId: new ObjectID("00000000-0000-4000-8000-000000000001"),
  offlineMonitorStatusId: new ObjectID("00000000-0000-4000-8000-000000000002"),
  defaultIncidentSeverityId: new ObjectID(
    "00000000-0000-4000-8000-000000000003",
  ),
  defaultAlertSeverityId: new ObjectID("00000000-0000-4000-8000-000000000004"),
};

const DEFAULT_MONITOR_STATUS_ID: ObjectID = new ObjectID(
  "00000000-0000-4000-8000-000000000005",
);

describe("FleetAlertPolicyBuilder", () => {
  test("every supported infrastructure resource type builds 1 fleet-scoped monitor covering all matching entities", () => {
    const infraCases: Array<{
      resourceType: MonitorRecommendationResourceType;
      monitorType: MonitorType;
      expectedStepKey: string;
      expectedIdentifierField: string;
      expectedFleetGroupByKey: string;
    }> = [
      {
        resourceType: MonitorRecommendationResourceType.Host,
        monitorType: MonitorType.Host,
        expectedStepKey: "hostMonitor",
        expectedIdentifierField: "hostIdentifier",
        expectedFleetGroupByKey: "resource.host.name",
      },
      {
        resourceType: MonitorRecommendationResourceType.Kubernetes,
        monitorType: MonitorType.Kubernetes,
        expectedStepKey: "kubernetesMonitor",
        expectedIdentifierField: "clusterIdentifier",
        expectedFleetGroupByKey: "resource.k8s.cluster.name",
      },
      {
        resourceType: MonitorRecommendationResourceType.Docker,
        monitorType: MonitorType.Docker,
        expectedStepKey: "dockerMonitor",
        expectedIdentifierField: "hostIdentifier",
        expectedFleetGroupByKey: "oneuptime.docker.host.name",
      },
      {
        resourceType: MonitorRecommendationResourceType.Podman,
        monitorType: MonitorType.Podman,
        expectedStepKey: "podmanMonitor",
        expectedIdentifierField: "hostIdentifier",
        expectedFleetGroupByKey: "oneuptime.podman.host.name",
      },
      {
        resourceType: MonitorRecommendationResourceType.DockerSwarm,
        monitorType: MonitorType.DockerSwarm,
        expectedStepKey: "dockerSwarmMonitor",
        expectedIdentifierField: "clusterIdentifier",
        expectedFleetGroupByKey: "resource.docker.swarm.cluster.name",
      },
      {
        resourceType: MonitorRecommendationResourceType.Proxmox,
        monitorType: MonitorType.Proxmox,
        expectedStepKey: "proxmoxMonitor",
        expectedIdentifierField: "clusterIdentifier",
        expectedFleetGroupByKey: "resource.proxmox.cluster.name",
      },
      {
        resourceType: MonitorRecommendationResourceType.VMware,
        monitorType: MonitorType.VMware,
        expectedStepKey: "vmwareMonitor",
        expectedIdentifierField: "vcenterIdentifier",
        expectedFleetGroupByKey: "resource.vmware.vcenter.name",
      },
      {
        resourceType: MonitorRecommendationResourceType.XcpNg,
        monitorType: MonitorType.XcpNg,
        expectedStepKey: "xcpNgMonitor",
        expectedIdentifierField: "poolIdentifier",
        expectedFleetGroupByKey: "resource.xcp_ng.pool.id",
      },
      {
        resourceType: MonitorRecommendationResourceType.OpenStack,
        monitorType: MonitorType.OpenStack,
        expectedStepKey: "openstackMonitor",
        expectedIdentifierField: "cloudIdentifier",
        expectedFleetGroupByKey: "resource.openstack.cloud.name",
      },
      {
        resourceType: MonitorRecommendationResourceType.Ceph,
        monitorType: MonitorType.Ceph,
        expectedStepKey: "cephMonitor",
        expectedIdentifierField: "clusterIdentifier",
        expectedFleetGroupByKey: "resource.ceph.cluster.name",
      },
      {
        resourceType: MonitorRecommendationResourceType.StorageArray,
        monitorType: MonitorType.StorageArray,
        expectedStepKey: "storageArrayMonitor",
        expectedIdentifierField: "arrayIdentifier",
        expectedFleetGroupByKey: "resource.storage.array.name",
      },
    ];

    for (const entry of infraCases) {
      expect(
        FleetAlertPolicyBuilder.supportsFleetScope(entry.resourceType),
      ).toBe(true);

      const recommendations: Array<MonitorRecommendation> =
        MonitorRecommendationCatalog.getAllPossibleRecommendations(
          entry.resourceType,
        ).filter((rec: MonitorRecommendation): boolean => {
          return rec.monitorType === entry.monitorType;
        });

      expect(recommendations.length).toBeGreaterThan(0);

      const rec: MonitorRecommendation = recommendations[0]!;
      const step: MonitorStep = FleetAlertPolicyBuilder.buildFleetMonitorStep({
        recommendation: rec,
        args: BASE_ARGS,
      });

      const config: Record<string, unknown> = (
        step.data as unknown as Record<string, Record<string, unknown>>
      )[entry.expectedStepKey]!;

      expect(config).toBeDefined();
      // Empty identifier => evaluates across ALL matching entities in the project.
      expect(config[entry.expectedIdentifierField]).toBe("");
      expect(config["resourceId"]).toBeUndefined();

      const queries: Array<{
        metricQueryData: { groupByAttributeKeys?: Array<string> };
      }> = (
        config["metricViewConfig"] as {
          queryConfigs: Array<{
            metricQueryData: { groupByAttributeKeys?: Array<string> };
          }>;
        }
      ).queryConfigs;

      expect(queries.length).toBeGreaterThan(0);
      for (const query of queries) {
        expect(query.metricQueryData.groupByAttributeKeys?.[0]).toBe(
          entry.expectedFleetGroupByKey,
        );
      }

      // MonitorStep validation accepts fleet-scoped steps.
      expect(
        MonitorStep.getValidationError(step, entry.monitorType),
      ).toBeNull();
      expect(
        FleetAlertPolicyBuilder.isFleetScopedStep(step, entry.monitorType),
      ).toBe(true);

      // Removing fleet group-by makes the empty-identifier step invalid again.
      for (const query of queries) {
        query.metricQueryData.groupByAttributeKeys = [];
      }
      expect(
        MonitorStep.getValidationError(step, entry.monitorType),
      ).not.toBeNull();
    }
  });

  test("preserves existing sub-entity group-by keys (e.g. filesystem mountpoint, k8s pod) after fleet identity key", () => {
    const hostDisk: MonitorRecommendation | undefined =
      MonitorRecommendationCatalog.getRecommendations(
        MonitorRecommendationResourceType.Host,
      ).find((rec: MonitorRecommendation): boolean => {
        return rec.templateId === "host-high-filesystem";
      });

    expect(hostDisk).toBeDefined();

    const step: MonitorStep = FleetAlertPolicyBuilder.buildFleetMonitorStep({
      recommendation: hostDisk!,
      args: BASE_ARGS,
    });

    const groupBy: Array<string> =
      step.data?.hostMonitor?.metricViewConfig?.queryConfigs?.[0]
        ?.metricQueryData?.groupByAttributeKeys || [];

    expect(groupBy[0]).toBe("resource.host.name");
    expect(groupBy.length).toBeGreaterThan(1);
    // Original sub-entity keys remain preserved alongside host identity.
    expect(groupBy).toEqual(expect.arrayContaining(["resource.host.name"]));
  });

  test("Kubernetes Logs recommendations drop cluster attribute filter and group by cluster attribute", () => {
    const k8sLogs: MonitorRecommendation | undefined =
      MonitorRecommendationCatalog.getRecommendations(
        MonitorRecommendationResourceType.Kubernetes,
      ).find((rec: MonitorRecommendation): boolean => {
        return rec.monitorType === MonitorType.Logs;
      });

    expect(k8sLogs).toBeDefined();

    const step: MonitorStep = FleetAlertPolicyBuilder.buildFleetMonitorStep({
      recommendation: k8sLogs!,
      args: BASE_ARGS,
    });

    expect(step.data?.logMonitor).toBeDefined();
    expect(
      step.data?.logMonitor?.attributes?.[
        KUBERNETES_CLUSTER_NAME_LOG_ATTRIBUTE
      ],
    ).toBeUndefined();
    expect(step.data?.logMonitor?.groupByAttributes).toContain(
      KUBERNETES_CLUSTER_NAME_LOG_ATTRIBUTE,
    );
  });

  test("Docker and Podman fleet rules never group by bare host.name", () => {
    for (const resourceType of [
      MonitorRecommendationResourceType.Docker,
      MonitorRecommendationResourceType.Podman,
    ]) {
      const baselines: Array<MonitorRecommendation> =
        FleetAlertPolicyBuilder.getBaselineRecommendations({ resourceType });

      expect(baselines.length).toBeGreaterThanOrEqual(3);

      for (const rec of baselines) {
        const step: MonitorStep = FleetAlertPolicyBuilder.buildFleetMonitorStep(
          {
            recommendation: rec,
            args: BASE_ARGS,
          },
        );
        const queries: Array<MetricQueryConfigData> =
          step.data?.dockerMonitor?.metricViewConfig?.queryConfigs ||
          step.data?.podmanMonitor?.metricViewConfig?.queryConfigs ||
          [];
        for (const query of queries) {
          const keys: Array<string> =
            query.metricQueryData.groupByAttributeKeys || [];
          expect(keys).not.toContain("host.name");
          expect(keys).not.toContain("resource.host.name");
        }
      }
    }
  });

  test("DatabaseServer fleet rules drop single database id filter and group by database identity", () => {
    const baselines: Array<MonitorRecommendation> =
      FleetAlertPolicyBuilder.getBaselineRecommendations({
        resourceType: MonitorRecommendationResourceType.DatabaseServer,
        context: {
          databaseEngine: "postgresql",
          databaseEngineMetricsReported: true,
        },
      });

    expect(baselines.length).toBeGreaterThanOrEqual(3);

    const stoppedRec: MonitorRecommendation | undefined = baselines.find(
      (rec: MonitorRecommendation): boolean => {
        return rec.templateId === "database-postgresql-engine-metrics-stopped";
      },
    );
    const connRec: MonitorRecommendation | undefined = baselines.find(
      (rec: MonitorRecommendation): boolean => {
        return rec.templateId === "database-postgresql-connections-high";
      },
    );

    expect(stoppedRec).toBeDefined();
    expect(connRec).toBeDefined();

    const stoppedStep: MonitorStep =
      FleetAlertPolicyBuilder.buildFleetMonitorStep({
        recommendation: stoppedRec!,
        args: BASE_ARGS,
      });
    const stoppedQuery: MetricQueryConfigData | undefined =
      stoppedStep.data?.metricMonitor?.metricViewConfig?.queryConfigs?.[0];
    expect(
      (
        stoppedQuery?.metricQueryData?.filterData?.attributes as
          | Dictionary<unknown>
          | undefined
      )?.[DATABASE_SERVER_ID_SCOPE_ATTRIBUTE],
    ).toBeUndefined();
    // Absence rule groups strictly by database server id so absent synthesis works cleanly.
    expect(stoppedQuery?.metricQueryData?.groupByAttributeKeys).toEqual([
      DATABASE_SERVER_ID_SCOPE_ATTRIBUTE,
    ]);

    const connStep: MonitorStep = FleetAlertPolicyBuilder.buildFleetMonitorStep(
      {
        recommendation: connRec!,
        args: BASE_ARGS,
      },
    );
    const connQuery: MetricQueryConfigData | undefined =
      connStep.data?.metricMonitor?.metricViewConfig?.queryConfigs?.[0];
    expect(
      (
        connQuery?.metricQueryData?.filterData?.attributes as
          | Dictionary<unknown>
          | undefined
      )?.[DATABASE_SERVER_ID_SCOPE_ATTRIBUTE],
    ).toBeUndefined();
    expect(connQuery?.metricQueryData?.groupByAttributeKeys).toEqual(
      expect.arrayContaining([
        DATABASE_SERVER_ID_SCOPE_ATTRIBUTE,
        "oneuptime.database.server.name",
      ]),
    );
  });

  test("Cloud fleet baseline rules cover AWS, Azure, and GCP without eventScope", () => {
    const awsRecs: Array<MonitorRecommendation> =
      FleetAlertPolicyBuilder.getBaselineRecommendations({
        resourceType: MonitorRecommendationResourceType.CloudResource,
        context: { cloudProvider: CloudProvider.AWS },
      });
    expect(awsRecs.length).toBeGreaterThanOrEqual(3);

    const awsStep: MonitorStep = FleetAlertPolicyBuilder.buildFleetMonitorStep({
      recommendation: awsRecs[0]!,
      args: BASE_ARGS,
    });
    const awsQuery: MetricQueryConfigData | undefined =
      awsStep.data?.metricMonitor?.metricViewConfig?.queryConfigs?.[0];
    expect(awsQuery?.eventScope).toBeUndefined();
    expect(
      (
        awsQuery?.metricQueryData?.filterData?.attributes as
          | Dictionary<unknown>
          | undefined
      )?.[AWS_CLOUDWATCH_NAMESPACE_ATTRIBUTE],
    ).toBe("AWS/EC2");
    expect(awsQuery?.metricQueryData?.groupByAttributeKeys).toContain(
      "Dimensions.InstanceId",
    );
    expect(awsQuery?.metricQueryData?.groupByAttributeKeys).toContain(
      CLOUD_REGION_ATTRIBUTE,
    );

    const azureRecs: Array<MonitorRecommendation> =
      FleetAlertPolicyBuilder.getBaselineRecommendations({
        resourceType: MonitorRecommendationResourceType.CloudResource,
        context: { cloudProvider: CloudProvider.Azure },
      });
    expect(azureRecs.length).toBeGreaterThanOrEqual(2);
    const azureStep: MonitorStep =
      FleetAlertPolicyBuilder.buildFleetMonitorStep({
        recommendation: azureRecs[0]!,
        args: BASE_ARGS,
      });
    expect(
      azureStep.data?.metricMonitor?.metricViewConfig?.queryConfigs?.[0]
        ?.metricQueryData?.groupByAttributeKeys,
    ).toContain(AZURE_MONITOR_RESOURCE_ID_ATTRIBUTE);

    const gcpRecs: Array<MonitorRecommendation> =
      FleetAlertPolicyBuilder.getBaselineRecommendations({
        resourceType: MonitorRecommendationResourceType.CloudResource,
        context: { cloudProvider: CloudProvider.GCP },
      });
    expect(gcpRecs.length).toBeGreaterThanOrEqual(2);
    const gcpStep: MonitorStep = FleetAlertPolicyBuilder.buildFleetMonitorStep({
      recommendation: gcpRecs[0]!,
      args: BASE_ARGS,
    });
    expect(
      (
        gcpStep.data?.metricMonitor?.metricViewConfig?.queryConfigs?.[0]
          ?.metricQueryData?.filterData?.attributes as
          | Dictionary<unknown>
          | undefined
      )?.[GCP_RESOURCE_TYPE_ATTRIBUTE],
    ).toBeDefined();
  });

  test("converts a single-resource CloudResource catalog recommendation into 1 account-wide fleet rule", () => {
    const singleCloudRecs: Array<MonitorRecommendation> =
      MonitorRecommendationCatalog.getRecommendations(
        MonitorRecommendationResourceType.CloudResource,
        {
          cloudProvider: CloudProvider.AWS,
          cloudResourceType: "AWS::EC2::Instance",
          cloudTelemetryAttributes: {
            Namespace: "AWS/EC2",
            "Dimensions.InstanceId": "i-0123456789abcdef0",
            [CLOUD_ACCOUNT_ID_ATTRIBUTE]: "123456789012",
            [CLOUD_REGION_ATTRIBUTE]: "us-east-1",
          },
        },
      );

    expect(singleCloudRecs.length).toBeGreaterThan(0);

    const fleetStep: MonitorStep =
      FleetAlertPolicyBuilder.buildFleetMonitorStep({
        recommendation: singleCloudRecs[0]!,
        args: { ...BASE_ARGS, monitorName: "EC2 Instances" },
      });

    const query: MetricQueryConfigData | undefined =
      fleetStep.data?.metricMonitor?.metricViewConfig?.queryConfigs?.[0];
    expect(query?.eventScope).toBeUndefined();
    expect(query?.metricQueryData?.filterData?.attributes).toEqual({
      Namespace: "AWS/EC2",
      [CLOUD_ACCOUNT_ID_ATTRIBUTE]: "123456789012",
    });
    expect(query?.metricQueryData?.groupByAttributeKeys).toEqual(
      expect.arrayContaining(["Dimensions.InstanceId", CLOUD_REGION_ATTRIBUTE]),
    );
  });

  test("fingerprints match saved fleet monitors, stay distinct from single-resource monitors, and deduplicate create plans", () => {
    const baselines: Array<MonitorRecommendation> =
      FleetAlertPolicyBuilder.getBaselineRecommendations({
        resourceType: MonitorRecommendationResourceType.Host,
      });

    expect(baselines.length).toBe(4);

    const firstRec: MonitorRecommendation = baselines[0]!;
    const fleetStep: MonitorStep =
      FleetAlertPolicyBuilder.buildFleetMonitorStep({
        recommendation: firstRec,
        args: BASE_ARGS,
      });

    const fleetFp: MonitorRecommendationFingerprint | undefined =
      MonitorRecommendationUtil.getFingerprintFromMonitorStep(fleetStep);
    expect(fleetFp).toBeDefined();
    expect(fleetFp?.resourceIdentifier).toBe("");
    expect(fleetFp?.configValues).toEqual(
      expect.arrayContaining([
        expect.stringMatching(/^fleetGroupBy=.*resource\.host\.name/),
      ]),
    );

    expect(
      FleetAlertPolicyBuilder.getFleetSerializedFingerprint({
        recommendation: firstRec,
        args: BASE_ARGS,
      }),
    ).toBe(MonitorRecommendationUtil.serializeFingerprint(fleetFp!));

    // Single-resource monitor on web-01 has a distinct fingerprint.
    const singleStep: MonitorStep = firstRec.getMonitorStep({
      ...BASE_ARGS,
      resourceIdentifier: "web-01",
      monitorName: "web-01",
    });
    const singleFp: MonitorRecommendationFingerprint | undefined =
      MonitorRecommendationUtil.getFingerprintFromMonitorStep(singleStep);
    expect(singleFp?.resourceIdentifier).toBe("web-01");
    expect(MonitorRecommendationUtil.serializeFingerprint(singleFp!)).not.toBe(
      MonitorRecommendationUtil.serializeFingerprint(fleetFp!),
    );

    // buildFleetCreatePlan skips already-covered fleet rules (idempotent).
    const plan: Array<MonitorRecommendationCreatePlanItem> =
      FleetAlertPolicyBuilder.buildFleetCreatePlan({
        recommendations: baselines,
        selectedRecommendationIds: baselines.map(
          (r: MonitorRecommendation): string => {
            return r.recommendationId;
          },
        ),
        args: BASE_ARGS,
        defaultMonitorStatusId: DEFAULT_MONITOR_STATUS_ID,
        notificationSettings: {
          notificationMode: MonitorRecommendationNotificationMode.Alert,
        },
        coveredRecommendationIds: new Set<string>([
          baselines[0]!.recommendationId,
          baselines[1]!.recommendationId,
        ]),
      });

    expect(plan).toHaveLength(2);
    expect(
      plan.map((p: MonitorRecommendationCreatePlanItem) => {
        return p.recommendation.recommendationId;
      }),
    ).toEqual([baselines[2]!.recommendationId, baselines[3]!.recommendationId]);
    for (const item of plan) {
      expect(item.monitor.name).toMatch(/^All Hosts - /);
    }
  });

  test("applies optional scopeAttributes (e.g. env=prod) to filters and monitor names", () => {
    const hostRec: MonitorRecommendation =
      FleetAlertPolicyBuilder.getBaselineRecommendations({
        resourceType: MonitorRecommendationResourceType.Host,
      })[0]!;

    const name: string = FleetAlertPolicyBuilder.getFleetMonitorName({
      recommendation: hostRec,
      scopeAttributes: { env: "prod" },
    });
    expect(name).toBe(`All Hosts (env=prod) - ${hostRec.name}`);

    const step: MonitorStep = FleetAlertPolicyBuilder.buildFleetMonitorStep({
      recommendation: hostRec,
      args: BASE_ARGS,
      scopeAttributes: { env: "prod" },
    });
    expect(
      step.data?.hostMonitor?.metricViewConfig?.queryConfigs?.[0]
        ?.metricQueryData?.filterData?.attributes,
    ).toMatchObject({ env: "prod" });
  });

  test("curated baseline packs have 3-5 rules for core infrastructure resource types", () => {
    for (const resourceType of [
      MonitorRecommendationResourceType.Host,
      MonitorRecommendationResourceType.Kubernetes,
      MonitorRecommendationResourceType.Docker,
      MonitorRecommendationResourceType.Podman,
      MonitorRecommendationResourceType.DockerSwarm,
      MonitorRecommendationResourceType.Proxmox,
      MonitorRecommendationResourceType.VMware,
      MonitorRecommendationResourceType.XcpNg,
      MonitorRecommendationResourceType.OpenStack,
      MonitorRecommendationResourceType.Ceph,
    ]) {
      const def: FleetScopeDefinition | undefined =
        FleetAlertPolicyBuilder.getFleetScopeDefinition(resourceType);
      expect(def).toBeDefined();

      const baselines: Array<MonitorRecommendation> =
        FleetAlertPolicyBuilder.getBaselineRecommendations({ resourceType });
      expect(baselines.length).toBeGreaterThanOrEqual(3);
      expect(baselines.length).toBeLessThanOrEqual(5);
    }
  });

  test("generalized entity absence synthesis covers silent clusters and databases", () => {
    const key: string | null = getEntityAbsenceGroupByKey(
      ["resource.k8s.cluster.name"],
      ["resource.k8s.cluster.name", "k8s.cluster.name"],
    );
    expect(key).toBe("resource.k8s.cluster.name");

    const presentSeries: Array<MetricSeriesResult> = [
      {
        fingerprint: "resource.k8s.cluster.name=prod-east",
        labels: { "resource.k8s.cluster.name": "prod-east" },
        aggregatedResults: [],
      },
    ];

    const absent: Array<MetricSeriesResult> = buildAbsentEntitySeries({
      presentSeries,
      expectedEntityIdentifiers: ["prod-east", "prod-west", "staging"],
      entityKey: "resource.k8s.cluster.name",
      slotCount: 1,
      canonicalize: false,
    });

    expect(absent).toHaveLength(2);
    expect(
      absent.map((s: MetricSeriesResult) => {
        return s.labels;
      }),
    ).toEqual([
      { "resource.k8s.cluster.name": "prod-west" },
      { "resource.k8s.cluster.name": "staging" },
    ]);
    expect(absent[0]!.aggregatedResults).toEqual([{ data: [] }]);
  });
});
