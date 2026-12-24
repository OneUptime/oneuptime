import "@testing-library/jest-dom";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import {
  act,
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import getJestMockFunction, { MockFunction } from "../../MockType";
import { PROJECT_ID, goTo } from "./SideMenuHarness";
import { serveCoverageFrom } from "./MonitorCoverageServer";
import {
  RecommendedMonitor,
  readRecommendedMonitors,
  stepsAsSent,
} from "../../Types/Monitor/Recommendation/RustRecommendedMonitors";

const getItemMock: MockFunction = getJestMockFunction();
const getListMock: MockFunction = getJestMockFunction();
const createOrUpdateMock: MockFunction = getJestMockFunction();

jest.mock("../../../UI/Utils/ModelAPI/ModelAPI", () => {
  return {
    __esModule: true,
    default: {
      getItem: (...args: Array<unknown>) => {
        return getItemMock(...args);
      },
      getList: (...args: Array<unknown>) => {
        return getListMock(...args);
      },
      createOrUpdate: (...args: Array<unknown>) => {
        return createOrUpdateMock(...args);
      },
    },
  };
});

jest.mock("../../../UI/Config", () => {
  return {
    ...(jest.requireActual("../../../UI/Config") as Record<string, unknown>),
    BILLING_ENABLED: false,
  };
});

jest.mock("../../../../App/FeatureSet/Dashboard/src/Utils/ProjectUser", () => {
  return {
    __esModule: true,
    default: {
      fetchProjectUsersAsDropdownOptions: () => {
        return Promise.resolve([]);
      },
    },
  };
});

import FleetBaselineAlertsPanel from "../../../../App/FeatureSet/Dashboard/src/Components/Recommendations/FleetBaselineAlertsPanel";
import FleetBaselineAlertsBanner from "../../../../App/FeatureSet/Dashboard/src/Components/Recommendations/FleetBaselineAlertsBanner";
import MonitorRecommendations from "../../../../App/FeatureSet/Dashboard/src/Components/Recommendations/MonitorRecommendations";
import CloudAccountMonitorRecommendations from "../../../../App/FeatureSet/Dashboard/src/Components/Recommendations/CloudAccountMonitorRecommendations";
import AddHostModal from "../../../../App/FeatureSet/Dashboard/src/Components/HostCollector/AddHostModal";
import AddResourceModal from "../../../../App/FeatureSet/Dashboard/src/Components/ResourceOnboarding/AddResourceModal";
import KUBERNETES_CLUSTER_ONBOARDING from "../../../../App/FeatureSet/Dashboard/src/Components/Kubernetes/KubernetesClusterOnboarding";
import AlertSeverity from "../../../Models/DatabaseModels/AlertSeverity";
import CloudConnection from "../../../Models/DatabaseModels/CloudConnection";
import CloudResource from "../../../Models/DatabaseModels/CloudResource";
import IncidentSeverity from "../../../Models/DatabaseModels/IncidentSeverity";
import Label from "../../../Models/DatabaseModels/Label";
import Monitor from "../../../Models/DatabaseModels/Monitor";
import MonitorStatus from "../../../Models/DatabaseModels/MonitorStatus";
import OnCallDutyPolicy from "../../../Models/DatabaseModels/OnCallDutyPolicy";
import RecommendationDismissal from "../../../Models/DatabaseModels/RecommendationDismissal";
import TelemetryIngestionKey from "../../../Models/DatabaseModels/TelemetryIngestionKey";
import HostCollectorConfig from "../../../Models/DatabaseModels/HostCollectorConfig";
import { CloudProvider } from "../../../Types/Cloud/CloudPlatform";
import { CloudResourceKind } from "../../../Types/Cloud/CloudResourceKind";
import { JSONObject } from "../../../Types/JSON";
import MetricQueryConfigData from "../../../Types/Metrics/MetricQueryConfigData";
import MonitorStep from "../../../Types/Monitor/MonitorStep";
import FleetAlertPolicyBuilder from "../../../Types/Monitor/Recommendation/FleetAlertPolicyBuilder";
import { getBaselineRecommendations } from "../../../Types/Monitor/Recommendation/FleetBaselineRecommendations";
// What the catalog offers a host: the tab hands its list the type's entry (#12734).
import hostRecommendations from "../../../Types/Monitor/Recommendation/Catalog/HostRecommendations";
import { MonitorRecommendationCoverageQuestion } from "../../../Types/Monitor/Recommendation/MonitorRecommendationCoverageQuestions";
import { MonitorRecommendationCreatePlanItem } from "../../../Types/Monitor/Recommendation/MonitorRecommendationCreateUtil";
import {
  MonitorRecommendation,
  MonitorRecommendationNotificationMode,
  MonitorRecommendationResourceType,
} from "../../../Types/Monitor/Recommendation/MonitorRecommendationTypes";
import ObjectID from "../../../Types/ObjectID";
import Permission from "../../../Types/Permission";
import PermissionUtil from "../../../UI/Utils/Permission";
import ProjectUtil from "../../../UI/Utils/Project";

const ONLINE_STATUS_ID: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-000000000001",
);
const OFFLINE_STATUS_ID: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-000000000002",
);
const INCIDENT_SEV_ID: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-000000000003",
);
const ALERT_SEV_ID: ObjectID = new ObjectID(
  "10000000-0000-4000-8000-000000000004",
);
const AWS_ACCOUNT: string = "123456789012";

let savedMonitors: Array<Monitor> = [];
let cloudResources: Array<CloudResource> = [];

function saved(model: Monitor): Monitor {
  model._id = ObjectID.generate().toString();
  return model;
}

function makeProjectDefaultsList(modelType: unknown): {
  data: Array<unknown>;
  count: number;
} {
  if (modelType === MonitorStatus) {
    const online: MonitorStatus = new MonitorStatus();
    online._id = ONLINE_STATUS_ID.toString();
    online.name = "Operational";
    online.isOperationalState = true;
    online.priority = 1;

    const offline: MonitorStatus = new MonitorStatus();
    offline._id = OFFLINE_STATUS_ID.toString();
    offline.name = "Offline";
    offline.isOfflineState = true;
    offline.priority = 2;

    return { data: [online, offline], count: 2 };
  }

  if (modelType === IncidentSeverity) {
    const sev: IncidentSeverity = new IncidentSeverity();
    sev._id = INCIDENT_SEV_ID.toString();
    sev.name = "Critical";
    sev.order = 1;
    return { data: [sev], count: 1 };
  }

  if (modelType === AlertSeverity) {
    const sev: AlertSeverity = new AlertSeverity();
    sev._id = ALERT_SEV_ID.toString();
    sev.name = "Critical";
    sev.order = 1;
    return { data: [sev], count: 1 };
  }

  if (modelType === OnCallDutyPolicy) {
    return { data: [], count: 0 };
  }

  if (modelType === Label || modelType === RecommendationDismissal) {
    return { data: [], count: 0 };
  }

  if (modelType === TelemetryIngestionKey) {
    const key: TelemetryIngestionKey = new TelemetryIngestionKey();
    key._id = "20000000-0000-4000-8000-000000000001";
    key.name = "Default Key";
    key.secretKey = new ObjectID("20000000-0000-4000-8000-000000000002");
    return { data: [key], count: 1 };
  }

  if (modelType === HostCollectorConfig) {
    return { data: [], count: 0 };
  }

  if (modelType === CloudConnection) {
    return { data: [], count: 0 };
  }

  if (modelType === CloudResource) {
    return { data: cloudResources, count: cloudResources.length };
  }

  return { data: [], count: 0 };
}

function makeEc2Resource(
  id: string,
  name: string,
  instanceId: string,
): CloudResource {
  const row: CloudResource = new CloudResource();
  const record: Record<string, unknown> = row as unknown as Record<
    string,
    unknown
  >;
  record["_id"] = id;
  record["name"] = name;
  record["cloudProvider"] = CloudProvider.AWS;
  record["cloudAccountId"] = AWS_ACCOUNT;
  record["cloudResourceKind"] = CloudResourceKind.Resource;
  record["cloudResourceType"] = "AWS::EC2::Instance";
  record["cloudRegion"] = "us-east-1";
  record["lastSeenAt"] = new Date();
  record["cloudReadings"] = {};
  record["cloudProperties"] = {};
  record["cloudConnectionId"] = "20000000-0000-4000-8000-000000000001";
  record["telemetryAttributes"] = {
    Namespace: "AWS/EC2",
    "Dimensions.InstanceId": instanceId,
    "resource.cloud.account.id": AWS_ACCOUNT,
    "resource.cloud.region": "us-east-1",
  };
  return row;
}

beforeEach(() => {
  getItemMock.mockReset();
  getListMock.mockReset();
  createOrUpdateMock.mockReset();

  savedMonitors = [];
  cloudResources = [
    makeEc2Resource("40000000-0000-4000-8000-000000000001", "web-1", "i-1111"),
    makeEc2Resource("40000000-0000-4000-8000-000000000002", "web-2", "i-2222"),
    makeEc2Resource("40000000-0000-4000-8000-000000000003", "web-3", "i-3333"),
  ];

  goTo(`/dashboard/${PROJECT_ID}/hosts`);
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));
  jest
    .spyOn(PermissionUtil, "getAllPermissions")
    .mockReturnValue([Permission.ProjectOwner]);

  getListMock.mockImplementation((args: unknown) => {
    const modelType: unknown = (args as { modelType: unknown }).modelType;
    return Promise.resolve(makeProjectDefaultsList(modelType));
  });

  createOrUpdateMock.mockImplementation((args: unknown) => {
    savedMonitors.push(saved((args as { model: Monitor }).model));
    return Promise.resolve({});
  });

  serveCoverageFrom(() => {
    return savedMonitors;
  });
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("FleetBaselineAlertsPanel (1-click baseline alerts inside Connect modals)", () => {
  test("pre-checks baseline rules, creates 1 fleet monitor per rule in 1 click, and collapses to active indicator", async () => {
    const onEnabled: MockFunction = getJestMockFunction();

    render(
      <MemoryRouter>
        <FleetBaselineAlertsPanel
          resourceType={MonitorRecommendationResourceType.Host}
          onBaselineEnabled={onEnabled}
        />
      </MemoryRouter>,
    );

    const panel: HTMLElement = await screen.findByTestId(
      "fleet-baseline-alerts-panel",
    );
    expect(
      within(panel).getByText("Enable recommended baseline alerts"),
    ).toBeInTheDocument();
    expect(within(panel).getAllByRole("listitem")).toHaveLength(4);

    const enableButton: HTMLElement = within(panel).getByTestId(
      "fleet-baseline-enable-button",
    );
    expect(enableButton).toHaveTextContent("Enable 4 Baseline Alerts");

    await act(async () => {
      fireEvent.click(enableButton);
    });

    await waitFor(() => {
      expect(
        screen.getByTestId("fleet-baseline-alerts-active"),
      ).toBeInTheDocument();
    });

    expect(savedMonitors).toHaveLength(4);
    for (const monitor of savedMonitors) {
      const step: MonitorStep | undefined =
        monitor.monitorSteps?.data?.monitorStepsInstanceArray?.[0];
      expect(step?.data?.hostMonitor?.hostIdentifier).toBe("");
      const queries: Array<MetricQueryConfigData> =
        step?.data?.hostMonitor?.metricViewConfig?.queryConfigs || [];
      expect(queries.length).toBeGreaterThan(0);
      expect(queries[0]?.metricQueryData?.groupByAttributeKeys?.[0]).toBe(
        "resource.host.name",
      );
    }

    expect(
      screen.getByTestId("fleet-baseline-alerts-active"),
    ).toHaveTextContent("Baseline alerts active (4 fleet rules)");
    expect(onEnabled).toHaveBeenCalledWith(4);
  });

  /*
   * What Rust's server is tested with: its test creates these monitors and
   * is asked these questions (ou-domain-core, baseline_alerts.rs, #17463).
   */
  test("creates and asks about the monitors Rust's server is tested with, and creates none again", async () => {
    const asked: ReturnType<typeof serveCoverageFrom> = serveCoverageFrom(
      () => {
        return savedMonitors;
      },
    );
    const panel: React.ReactElement = (
      <MemoryRouter>
        <FleetBaselineAlertsPanel
          resourceType={MonitorRecommendationResourceType.Host}
        />
      </MemoryRouter>
    );

    const { unmount } = render(panel);
    const enableButton: HTMLElement = await screen.findByTestId(
      "fleet-baseline-enable-button",
    );
    await act(async () => {
      fireEvent.click(enableButton);
    });
    await screen.findByTestId("fleet-baseline-alerts-active");

    const rules: Array<RecommendedMonitor> =
      readRecommendedMonitors().recommended.filter(
        (rule: RecommendedMonitor): boolean => {
          return rule.key.startsWith("fleet Host:");
        },
      );
    expect(savedMonitors.map(stepsAsSent)).toEqual(
      rules.map((rule: RecommendedMonitor): JSONObject => {
        return rule.monitorSteps;
      }),
    );

    unmount();
    render(panel);

    expect(
      await screen.findByTestId("fleet-baseline-alerts-active"),
    ).toHaveTextContent("Baseline alerts active (4 fleet rules)");
    expect(asked).toHaveBeenLastCalledWith(
      rules.map(
        (rule: RecommendedMonitor): MonitorRecommendationCoverageQuestion => {
          return {
            key: rule.key.replace("fleet ", ""),
            monitorType: rule.monitorType,
            fingerprints: rule.fingerprints,
          };
        },
      ),
    );
    expect(
      screen.queryByTestId("fleet-baseline-enable-button"),
    ).not.toBeInTheDocument();
    expect(createOrUpdateMock).toHaveBeenCalledTimes(4);
  });

  test("idempotency: creates only the missing fleet baseline rules when some already exist", async () => {
    const baselines: Array<MonitorRecommendation> = getBaselineRecommendations({
      resourceType: MonitorRecommendationResourceType.Host,
    });

    // Pre-seed 2 of the 4 fleet baseline monitors.
    const seededPlan: Array<MonitorRecommendationCreatePlanItem> =
      FleetAlertPolicyBuilder.buildFleetCreatePlan({
        recommendations: baselines.slice(0, 2),
        selectedRecommendationIds: baselines
          .slice(0, 2)
          .map((r: MonitorRecommendation) => {
            return r.recommendationId;
          }),
        args: {
          onlineMonitorStatusId: ONLINE_STATUS_ID,
          offlineMonitorStatusId: OFFLINE_STATUS_ID,
          defaultIncidentSeverityId: INCIDENT_SEV_ID,
          defaultAlertSeverityId: ALERT_SEV_ID,
        },
        defaultMonitorStatusId: ONLINE_STATUS_ID,
        notificationSettings: {
          notificationMode: MonitorRecommendationNotificationMode.Alert,
        },
      });
    for (const item of seededPlan) {
      savedMonitors.push(saved(item.monitor));
    }

    render(
      <MemoryRouter>
        <FleetBaselineAlertsPanel
          resourceType={MonitorRecommendationResourceType.Host}
        />
      </MemoryRouter>,
    );

    const enableButton: HTMLElement = await screen.findByTestId(
      "fleet-baseline-enable-button",
    );
    expect(enableButton).toHaveTextContent("Enable 2 Baseline Alerts");

    await act(async () => {
      fireEvent.click(enableButton);
    });

    await waitFor(() => {
      expect(
        screen.getByTestId("fleet-baseline-alerts-active"),
      ).toBeInTheDocument();
    });

    // Only the 2 missing rules were created (4 total, zero duplicates).
    expect(createOrUpdateMock).toHaveBeenCalledTimes(2);
    expect(savedMonitors).toHaveLength(4);
  });

  test("AddHostModal and AddResourceModal surface 1-click baseline alerts directly inside the dialog", async () => {
    render(
      <MemoryRouter>
        <AddHostModal onClose={() => {}} />
      </MemoryRouter>,
    );

    expect(
      await screen.findByTestId("fleet-baseline-alerts-panel"),
    ).toBeInTheDocument();

    cleanup();

    render(
      <MemoryRouter>
        <AddResourceModal
          onboarding={KUBERNETES_CLUSTER_ONBOARDING}
          onClose={() => {}}
        />
      </MemoryRouter>,
    );

    expect(
      await screen.findByTestId("fleet-baseline-alerts-panel"),
    ).toBeInTheDocument();
    expect(
      screen.getByText("Fleet-wide rules for All Kubernetes Clusters:"),
    ).toBeInTheDocument();
  });

  test("toggling opt-out OFF hides the baseline rules and skips creation, and Database/Cloud contexts show provider/engine rules", async () => {
    render(
      <MemoryRouter>
        <FleetBaselineAlertsPanel
          resourceType={MonitorRecommendationResourceType.DatabaseServer}
          resourceContext={{
            databaseEngine: "postgresql",
            databaseEngineMetricsReported: true,
          }}
        />
      </MemoryRouter>,
    );

    const panel: HTMLElement = await screen.findByTestId(
      "fleet-baseline-alerts-panel",
    );
    expect(
      within(panel).getByTestId("fleet-baseline-rules-list"),
    ).toBeInTheDocument();

    const toggle: HTMLElement = within(panel).getByRole("switch");
    expect(toggle).toHaveAttribute("aria-checked", "true");

    await act(async () => {
      fireEvent.click(toggle);
    });

    expect(toggle).toHaveAttribute("aria-checked", "false");
    expect(
      within(panel).queryByTestId("fleet-baseline-rules-list"),
    ).not.toBeInTheDocument();
    expect(createOrUpdateMock).not.toHaveBeenCalled();

    cleanup();

    render(
      <MemoryRouter>
        <FleetBaselineAlertsPanel
          resourceType={MonitorRecommendationResourceType.CloudResource}
          resourceContext={{ cloudProvider: CloudProvider.AWS }}
        />
      </MemoryRouter>,
    );

    const cloudPanel: HTMLElement = await screen.findByTestId(
      "fleet-baseline-alerts-panel",
    );
    expect(
      within(cloudPanel).getByTestId("fleet-baseline-rules-list"),
    ).toBeInTheDocument();
    expect(
      within(cloudPanel).getByText("Fleet-wide rules for All Cloud Resources:"),
    ).toBeInTheDocument();
  });
});

describe("FleetBaselineAlertsBanner (project-level list page overview)", () => {
  test("offers 1-click baseline setup when missing, then collapses to active indicator with fleet rules drawer", async () => {
    render(
      <MemoryRouter>
        <FleetBaselineAlertsBanner
          resourceType={MonitorRecommendationResourceType.Host}
        />
      </MemoryRouter>,
    );

    const banner: HTMLElement = await screen.findByTestId(
      "fleet-baseline-banner-setup",
    );
    expect(banner).toHaveTextContent("Fleet Baseline Alerts");

    await act(async () => {
      fireEvent.click(
        within(banner).getByTestId("fleet-baseline-banner-enable-button"),
      );
    });

    const createBtn: HTMLElement = await screen.findByRole("button", {
      name: "Create Monitors",
    });

    await act(async () => {
      fireEvent.click(createBtn);
    });

    await waitFor(() => {
      expect(
        screen.getByTestId("fleet-baseline-banner-active"),
      ).toBeInTheDocument();
    });

    expect(savedMonitors).toHaveLength(4);
    expect(
      screen.getByTestId("fleet-baseline-banner-active"),
    ).toHaveTextContent("Baseline alerts active (4 fleet rules)");

    // Open active rules drawer and verify links to created fleet monitors.
    await act(async () => {
      fireEvent.click(screen.getByTestId("fleet-baseline-view-rules-button"));
    });

    const drawerList: HTMLElement = await screen.findByTestId(
      "fleet-baseline-drawer-list",
    );
    expect(within(drawerList).getAllByText("View monitor")).toHaveLength(4);
  });
});

describe("Fleet-wide vs Single-Resource mode in MonitorRecommendations", () => {
  test("switching to Fleet-wide creates 1 fleet monitor covering all hosts, and single-resource mode recognizes fleet coverage", async () => {
    render(
      <MemoryRouter>
        <MonitorRecommendations
          resourceType={MonitorRecommendationResourceType.Host}
          catalogDefinition={hostRecommendations}
          resourceIdentifier="web-01"
          resourceDisplayName="web-01"
          resourceId={new ObjectID("30000000-0000-4000-8000-000000000001")}
        />
      </MemoryRouter>,
    );

    const switcher: HTMLElement = await screen.findByTestId(
      "recommendations-scope-switcher",
    );
    expect(
      within(switcher).getByTestId("recommendations-scope-single"),
    ).toHaveAttribute("aria-checked", "true");

    await act(async () => {
      fireEvent.click(
        within(switcher).getByTestId("recommendations-scope-fleet"),
      );
    });

    expect(
      within(switcher).getByTestId("recommendations-scope-fleet"),
    ).toHaveAttribute("aria-checked", "true");

    // Pick High CPU Utilization in fleet mode and create 1 fleet monitor.
    const cpuCard: HTMLElement = await screen.findByTestId(
      "recommendation-card-Host:host-high-cpu",
    );
    await act(async () => {
      fireEvent.click(
        within(cpuCard).getByTestId(
          "recommendation-card-select-Host:host-high-cpu",
        ),
      );
    });

    const selectionBar: HTMLElement = await screen.findByTestId(
      "recommendations-selection-bar",
    );
    await act(async () => {
      fireEvent.click(
        within(selectionBar).getByRole("button", {
          name: /Create 1 Selected Monitor/,
        }),
      );
    });

    const submitBtn: HTMLElement = await screen.findByRole("button", {
      name: "Create Monitors",
    });
    await act(async () => {
      fireEvent.click(submitBtn);
    });

    await waitFor(() => {
      expect(savedMonitors).toHaveLength(1);
    });

    const created: Monitor = savedMonitors[0]!;
    expect(created.name).toBe("All Hosts - High CPU Utilization");
    const step: MonitorStep | undefined =
      created.monitorSteps?.data?.monitorStepsInstanceArray?.[0];
    expect(step?.data?.hostMonitor?.hostIdentifier).toBe("");
    expect(
      step?.data?.hostMonitor?.metricViewConfig?.queryConfigs?.[0]
        ?.metricQueryData?.groupByAttributeKeys?.[0],
    ).toBe("resource.host.name");

    // Switching back to "This host only" recognizes the fleet monitor already covers web-01.
    await act(async () => {
      fireEvent.click(screen.getByTestId("recommendations-scope-single"));
    });

    await waitFor(() => {
      expect(
        screen.queryByTestId("recommendation-card-Host:host-high-cpu"),
      ).not.toBeInTheDocument();
    });
  });
});

describe("CloudAccountMonitorRecommendations Fleet-wide mode", () => {
  test("creates 1 fleet-wide monitor covering all 3 EC2 instances instead of 3 separate per-instance monitors", async () => {
    render(
      <MemoryRouter>
        <CloudAccountMonitorRecommendations
          provider={CloudProvider.AWS}
          cloudAccountId={AWS_ACCOUNT}
        />
      </MemoryRouter>,
    );

    const fleetRadio: HTMLElement = await screen.findByTestId(
      "cloud-account-scope-fleet",
    );

    await act(async () => {
      fireEvent.click(fleetRadio);
    });

    const addFleetBtn: HTMLElement = await screen.findByTestId(
      "cloud-account-recommendation-add-fleet-CloudResource:cloud-aws-ec2-high-cpu",
    );

    await act(async () => {
      fireEvent.click(addFleetBtn);
    });

    const createBtn: HTMLElement = await screen.findByRole("button", {
      name: "Create Monitors",
    });

    await act(async () => {
      fireEvent.click(createBtn);
    });

    await waitFor(() => {
      expect(savedMonitors).toHaveLength(1);
    });

    // 1 single monitor covers all 3 instances (instead of 3 separate Monitor rows).
    const fleetMonitor: Monitor = savedMonitors[0]!;
    const query: MetricQueryConfigData | undefined =
      fleetMonitor.monitorSteps?.data?.monitorStepsInstanceArray?.[0]?.data
        ?.metricMonitor?.metricViewConfig?.queryConfigs?.[0];

    expect(query?.eventScope).toBeUndefined();
    expect(query?.metricQueryData?.filterData?.attributes).toEqual({
      Namespace: "AWS/EC2",
      "resource.cloud.account.id": AWS_ACCOUNT,
    });
    expect(query?.metricQueryData?.groupByAttributeKeys).toEqual(
      expect.arrayContaining([
        "Dimensions.InstanceId",
        "resource.cloud.region",
      ]),
    );
  });
});
