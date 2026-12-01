import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import fs from "fs";
import path from "path";
import Route from "Common/Types/API/Route";
import ObjectID from "Common/Types/ObjectID";
import ServiceType from "Common/Types/Telemetry/ServiceType";
import ProjectUtil from "Common/UI/Utils/Project";
import {
  TELEMETRY_ENTITY_PAGE_MAP,
  getTelemetryEntityRoute,
  getTraceServiceRoute,
} from "../../FeatureSet/Dashboard/src/Utils/TelemetryEntityRoute";

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "../../FeatureSet/Dashboard/src",
);

const PROJECT_ID: string = "11111111-1111-4111-8111-111111111111";
const ENTITY_ID: string = "22222222-2222-4222-8222-222222222222";

function readDashboardSource(relativePath: string): string {
  return fs.readFileSync(path.join(DASHBOARD_SRC, relativePath), "utf8");
}

describe("TelemetryEntityRoute (#11891)", () => {
  beforeEach(() => {
    jest
      .spyOn(ProjectUtil, "getCurrentProjectId")
      .mockReturnValue(new ObjectID(PROJECT_ID));
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("resolves every mapped ServiceType to a populated Dashboard route", () => {
    const entries: Array<[string, unknown]> = Object.entries(
      TELEMETRY_ENTITY_PAGE_MAP,
    );
    expect(entries.length).toBeGreaterThanOrEqual(25);

    for (const [serviceType] of entries) {
      const route: Route | undefined = getTelemetryEntityRoute({
        entityId: ENTITY_ID,
        entityType: serviceType as ServiceType,
        projectId: PROJECT_ID,
      });

      expect(route).toBeDefined();
      expect(route!.toString()).toContain(ENTITY_ID);
      expect(route!.toString()).not.toContain(":id");
    }
  });

  test("maps key entity kinds to their native Dashboard detail pages", () => {
    expect(
      getTelemetryEntityRoute({
        entityId: ENTITY_ID,
        entityType: ServiceType.OpenTelemetry,
        projectId: PROJECT_ID,
      })?.toString(),
    ).toContain(`/service/${ENTITY_ID}`);

    expect(
      getTelemetryEntityRoute({
        entityId: ENTITY_ID,
        entityType: ServiceType.Host,
        projectId: PROJECT_ID,
      })?.toString(),
    ).toContain(`/host/${ENTITY_ID}`);

    expect(
      getTelemetryEntityRoute({
        entityId: ENTITY_ID,
        entityType: ServiceType.KubernetesCluster,
        projectId: PROJECT_ID,
      })?.toString(),
    ).toContain(`/kubernetes/${ENTITY_ID}`);

    expect(
      getTelemetryEntityRoute({
        entityId: ENTITY_ID,
        entityType: ServiceType.RealUserMonitor,
        projectId: PROJECT_ID,
      })?.toString(),
    ).toContain(`/rum/${ENTITY_ID}`);

    expect(
      getTelemetryEntityRoute({
        entityId: ENTITY_ID,
        entityType: ServiceType.DatabaseServer,
        projectId: PROJECT_ID,
      })?.toString(),
    ).toContain(`/databases/${ENTITY_ID}`);

    expect(
      getTelemetryEntityRoute({
        entityId: ENTITY_ID,
        entityType: ServiceType.IoTDevice,
        projectId: PROJECT_ID,
      })?.toString(),
    ).toContain(`/iot/${ENTITY_ID}`);
  });

  test("returns undefined for Unknown, synthetic projectId buckets, and invalid UUIDs", () => {
    expect(
      getTelemetryEntityRoute({
        entityId: ENTITY_ID,
        entityType: ServiceType.Unknown,
        projectId: PROJECT_ID,
      }),
    ).toBeUndefined();

    expect(
      getTelemetryEntityRoute({
        entityId: PROJECT_ID,
        entityType: ServiceType.OpenTelemetry,
        projectId: PROJECT_ID,
      }),
    ).toBeUndefined();

    expect(
      getTelemetryEntityRoute({
        entityId: PROJECT_ID.toUpperCase(),
        entityType: ServiceType.OpenTelemetry,
        projectId: PROJECT_ID,
      }),
    ).toBeUndefined();

    expect(
      getTelemetryEntityRoute({
        entityId: "not-a-uuid",
        entityType: ServiceType.OpenTelemetry,
        projectId: PROJECT_ID,
      }),
    ).toBeUndefined();

    expect(
      getTelemetryEntityRoute({
        entityId: "",
        entityType: ServiceType.OpenTelemetry,
        projectId: PROJECT_ID,
      }),
    ).toBeUndefined();

    expect(
      getTelemetryEntityRoute({
        entityId: ENTITY_ID,
        entityType: undefined,
        projectId: PROJECT_ID,
      }),
    ).toBeUndefined();
  });

  test("getTraceServiceRoute links real services and skips synthetic project buckets", () => {
    expect(getTraceServiceRoute(ENTITY_ID, PROJECT_ID)?.toString()).toContain(
      `/service/${ENTITY_ID}`,
    );
    expect(getTraceServiceRoute(PROJECT_ID, PROJECT_ID)).toBeUndefined();
    expect(getTraceServiceRoute("", PROJECT_ID)).toBeUndefined();
  });
});

describe("Clickable telemetry entities & scoped viewer actions wiring (#11891)", () => {
  test("LogsViewer, TraceHeader, TraceSpanPanel, and ProfileViewPage link emitting entities", () => {
    expect(readDashboardSource("Components/Logs/LogsViewer.tsx")).toContain(
      "getEntityRoute={getEntityRoute}",
    );
    expect(
      readDashboardSource("Components/Traces/TraceDetail/TraceHeader.tsx"),
    ).toContain('dataTestId="trace-root-service-link"');
    expect(
      readDashboardSource("Components/Traces/TraceDetail/TraceSpanPanel.tsx"),
    ).toContain('dataTestId="span-panel-service-link"');
    expect(readDashboardSource("Pages/Profiles/View/Index.tsx")).toContain(
      'dataTestId="profile-entity-link"',
    );
  });

  const SCOPED_VIEWER_FILES: Array<string> = [
    "Components/Kubernetes/KubernetesLogsTab.tsx",
    "Pages/AppPlatforms/View/Logs.tsx",
    "Pages/Ceph/View/Logs.tsx",
    "Pages/Cloud/View/Logs.tsx",
    "Pages/Database/View/Logs.tsx",
    "Pages/Docker/View/ContainerDetail.tsx",
    "Pages/Docker/View/Logs.tsx",
    "Pages/DockerSwarm/View/Logs.tsx",
    "Pages/DockerSwarm/View/TaskDetail.tsx",
    "Pages/Host/View/Logs.tsx",
    "Pages/Inventory/View/Logs.tsx",
    "Pages/IoT/View/Logs.tsx",
    "Pages/Kubernetes/View/Logs.tsx",
    "Pages/NetworkDevice/View/Logs.tsx",
    "Pages/OpenStack/View/Logs.tsx",
    "Pages/Podman/View/ContainerDetail.tsx",
    "Pages/Podman/View/Logs.tsx",
    "Pages/Proxmox/View/Logs.tsx",
    "Pages/Rum/View/Logs.tsx",
    "Pages/Serverless/View/Logs.tsx",
    "Pages/StorageArray/View/Logs.tsx",
    "Pages/VMware/View/Logs.tsx",
    "Pages/XcpNg/View/Logs.tsx",
    "Pages/AppPlatforms/View/App.tsx",
    "Pages/AppPlatforms/View/Traces.tsx",
    "Pages/Database/View/Traces.tsx",
    "Pages/Docker/View/Traces.tsx",
    "Pages/Host/View/Traces.tsx",
    "Pages/Inventory/View/Traces.tsx",
    "Pages/Kubernetes/View/Traces.tsx",
    "Pages/MessageQueue/View/Traces.tsx",
    "Pages/OpenStack/View/Traces.tsx",
    "Pages/Podman/View/Traces.tsx",
    "Pages/Rum/View/Traces.tsx",
    "Pages/Serverless/View/Traces.tsx",
  ];

  test.each(SCOPED_VIEWER_FILES)(
    "%s enables offersCreateMonitor so scoped viewers offer Create Monitor, Add to Dashboard, and Declare Incident",
    (relativePath: string) => {
      expect(readDashboardSource(relativePath)).toContain(
        "offersCreateMonitor={true}",
      );
    },
  );
});
