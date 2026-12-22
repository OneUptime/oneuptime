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
  cleanup,
  fireEvent,
  render,
  screen,
  waitFor,
  within,
} from "@testing-library/react";
import * as React from "react";
import { MemoryRouter } from "react-router-dom";
import Dashboard from "../../../Models/DatabaseModels/Dashboard";
import Host from "../../../Models/DatabaseModels/Host";
import InventoryItem from "../../../Models/DatabaseModels/InventoryItem";
import KubernetesCluster from "../../../Models/DatabaseModels/KubernetesCluster";
import Project from "../../../Models/DatabaseModels/Project";
import DatabaseServerEndpoint from "../../../Models/DatabaseModels/DatabaseServerEndpoint";
import HTTPResponse from "../../../Types/API/HTTPResponse";
import Route from "../../../Types/API/Route";
import AggregationType from "../../../Types/BaseDatabase/AggregationType";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import { JSONObject, ObjectType } from "../../../Types/JSON";
import ObjectID from "../../../Types/ObjectID";
import {
  MinifiedStackFrame,
  ResolvedStackFrame,
} from "../../../Types/Telemetry/SourceMap";
import API from "../../../UI/Utils/API/API";
import AnalyticsModelAPI from "../../../UI/Utils/AnalyticsModelAPI/AnalyticsModelAPI";
import ModelAPI from "../../../UI/Utils/ModelAPI/ModelAPI";
import Navigation from "../../../UI/Utils/Navigation";
import ProjectUtil from "../../../UI/Utils/Project";
import Toast from "../../../UI/Utils/Toast";
import User from "../../../UI/Utils/User";
import AddTelemetryToDashboardModal, {
  buildLogChartWidget,
} from "../../../../App/FeatureSet/Dashboard/src/Components/Telemetry/AddTelemetryToDashboardModal";
import StackFrameViewer from "../../../../App/FeatureSet/Dashboard/src/Components/Exceptions/StackFrameViewer";
import TraceSignals from "../../../../App/FeatureSet/Dashboard/src/Components/Traces/TraceDetail/TraceSignals";
import TelemetryPrivacyRulesHub from "../../../../App/FeatureSet/Dashboard/src/Components/Telemetry/TelemetryPrivacyRulesHub";
import { PROJECT_ID, goTo } from "./SideMenuHarness";

/*
 * UI REGRESSION TESTS FOR #11684:
 *   1. AddTelemetryToDashboardModal: add widget to existing dashboard OR create a new dashboard inline
 *   2. StackFrameViewer: "Upload source map" link beside minified frames vs hidden when resolved
 *   3. TraceSignals Metrics tab: ALWAYS displays Service RED + Host/Pod CPU & Memory + Owning Infrastructure links even with 0 exemplars, and preserves ?traceTime=&traceId= on Metric Explorer links
 *   4. TelemetryPrivacyRulesHub: tabbed hub (?tab=logs|traces|metrics) and Data Security link
 */

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Logs/Settings/ScrubRules",
  () => {
    return {
      __esModule: true,
      default: () => {
        return (
          <div data-testid="mock-log-scrub-rules">Log Scrub Rules Table</div>
        );
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Traces/Settings/ScrubRules",
  () => {
    return {
      __esModule: true,
      default: () => {
        return (
          <div data-testid="mock-trace-scrub-rules">
            Trace Scrub Rules Table
          </div>
        );
      },
    };
  },
);

jest.mock(
  "../../../../App/FeatureSet/Dashboard/src/Pages/Metrics/Settings/PipelineRules",
  () => {
    return {
      __esModule: true,
      default: () => {
        return (
          <div data-testid="mock-metric-pipeline-rules">
            Metric Pipeline Rules Table
          </div>
        );
      },
    };
  },
);

const SERVICE_ID: string = "60000000-0000-4000-8000-0000000000a1";
const TRACE_ID: string = "4bf92f3577b34da6a3ce929d0e0e4736";
const DASHBOARD_ID: string = "70000000-0000-4000-8000-0000000000d1";
const NEW_DASHBOARD_ID: string = "70000000-0000-4000-8000-0000000000d2";
const CLUSTER_ID: string = "80000000-0000-4000-8000-0000000000c1";
const HOST_ID: string = "80000000-0000-4000-8000-0000000000h1".replace(
  "h",
  "a",
);
const DB_ID: string = "80000000-0000-4000-8000-0000000000b1";

beforeEach(() => {
  goTo(`/dashboard/${PROJECT_ID}/traces/${TRACE_ID}`);
  const project: Project = new Project();
  project._id = PROJECT_ID;
  jest.spyOn(ProjectUtil, "getCurrentProject").mockReturnValue(project);
  jest
    .spyOn(ProjectUtil, "getCurrentProjectId")
    .mockReturnValue(new ObjectID(PROJECT_ID));
  jest.spyOn(User, "isMasterAdmin").mockReturnValue(true);
});

afterEach(() => {
  cleanup();
  jest.restoreAllMocks();
});

describe("AddTelemetryToDashboardModal (#11684)", () => {
  test("creates a brand-new dashboard inline and saves the telemetry widget to it", async () => {
    const createdDashboard: Dashboard = new Dashboard();
    createdDashboard._id = NEW_DASHBOARD_ID;
    createdDashboard.name = "Checkout Logs Board";

    const createSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ModelAPI, "create")
      .mockResolvedValue(
        new HTTPResponse<Dashboard>(
          200,
          createdDashboard as unknown as JSONObject,
          {},
        ),
      );
    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: [],
      count: 0,
      skip: 0,
      limit: 10,
    });
    const toastSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(Toast, "success")
      .mockImplementation(() => {
        return "toast-id";
      });
    const onClose: ReturnType<typeof jest.fn> = jest.fn();

    render(
      <MemoryRouter>
        <AddTelemetryToDashboardModal
          buildComponent={() => {
            return buildLogChartWidget({
              title: "Checkout Errors",
              severityFilters: ["Error"],
            });
          }}
          defaultNewDashboardName="Checkout Logs Board"
          onClose={onClose}
        />
      </MemoryRouter>,
    );

    fireEvent.click(screen.getByTestId("add-to-dashboard-mode-new"));
    const submitBtn: HTMLElement = screen.getByRole("button", {
      name: "Create and Add Widget",
    });
    fireEvent.click(submitBtn);

    await waitFor(() => {
      expect(createSpy).toHaveBeenCalledTimes(1);
    });

    const createdArg: { model: Dashboard } = createSpy.mock.calls[0]![0] as {
      model: Dashboard;
    };
    expect(createdArg.model.name).toBe("Checkout Logs Board");
    expect(createdArg.model.dashboardViewConfig?.components).toHaveLength(1);
    expect(
      createdArg.model.dashboardViewConfig?.components[0]?.componentType,
    ).toBe(DashboardComponentType.LogChart);
    expect(toastSpy).toHaveBeenCalled();
    expect(onClose).toHaveBeenCalled();
  });

  test("appends a widget to an existing dashboard while preserving stored components", async () => {
    const existing: Dashboard = new Dashboard();
    existing._id = DASHBOARD_ID;
    existing.name = "SRE Overview";

    const existingWithConfig: Dashboard = new Dashboard();
    existingWithConfig._id = DASHBOARD_ID;
    existingWithConfig.name = "SRE Overview";
    existingWithConfig.dashboardViewConfig = {
      _type: ObjectType.DashboardViewConfig,
      components: [
        {
          _type: ObjectType.DashboardComponent,
          componentType: DashboardComponentType.Text,
          componentId: new ObjectID("90000000-0000-4000-8000-000000000001"),
          topInDashboardUnits: 0,
          leftInDashboardUnits: 0,
          widthInDashboardUnits: 6,
          heightInDashboardUnits: 3,
          minWidthInDashboardUnits: 2,
          minHeightInDashboardUnits: 1,
          arguments: {
            text: "Existing note",
            isBold: false,
            isItalic: false,
            isUnderline: false,
            isMarkdown: false,
          },
        },
      ],
      heightInDashboardUnits: 6,
    };

    jest.spyOn(ModelAPI, "getList").mockResolvedValue({
      data: [existing],
      count: 1,
      skip: 0,
      limit: 10,
    });
    jest.spyOn(ModelAPI, "getItem").mockResolvedValue(existingWithConfig);
    const updateSpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(ModelAPI, "updateById")
      .mockResolvedValue(
        new HTTPResponse<Dashboard>(
          200,
          existingWithConfig as unknown as JSONObject,
          {},
        ),
      );
    jest.spyOn(Toast, "success").mockImplementation(() => {
      return "toast-id";
    });
    const onClose: ReturnType<typeof jest.fn> = jest.fn();

    render(
      <MemoryRouter>
        <AddTelemetryToDashboardModal
          buildComponent={() => {
            return buildLogChartWidget({ title: "New Log Widget" });
          }}
          onClose={onClose}
        />
      </MemoryRouter>,
    );

    const row: HTMLElement = await screen.findByText("SRE Overview");
    fireEvent.click(row);
    fireEvent.click(screen.getByRole("button", { name: "Add to Dashboard" }));

    await waitFor(() => {
      expect(updateSpy).toHaveBeenCalledTimes(1);
    });

    const updateArgs: {
      data: { dashboardViewConfig: { components: Array<unknown> } };
    } = updateSpy.mock.calls[0]![0] as unknown as {
      data: { dashboardViewConfig: { components: Array<unknown> } };
    };
    expect(updateArgs.data.dashboardViewConfig.components).toHaveLength(2);
    expect(onClose).toHaveBeenCalled();
  });
});

describe("StackFrameViewer Upload Source Map link (#11684)", () => {
  const MINIFIED_FRAMES: Array<MinifiedStackFrame> = [
    {
      functionName: "e",
      fileName: "https://cdn.example.com/assets/app.min.js",
      lineNumber: 1,
      columnNumber: 4201,
      inApp: true,
    },
  ];

  test("renders Upload source map link beside minified frames with release context", () => {
    const route: Route = new Route(
      `/dashboard/${PROJECT_ID}/services/${SERVICE_ID}/source-maps`,
    );

    render(
      <StackFrameViewer
        stackTrace={
          "TypeError: boom\n    at e (https://cdn.example.com/assets/app.min.js:1:4201)"
        }
        parsedFrames={JSON.stringify(MINIFIED_FRAMES)}
        sourceMapsRoute={route}
        release="web@2.14.0"
      />,
    );

    const banner: HTMLElement = screen.getByTestId(
      "stack-trace-upload-source-map-banner",
    );
    expect(banner).toHaveTextContent("web@2.14.0");
    const uploadLink: HTMLElement = screen.getByTestId(
      "stack-frame-upload-source-map",
    );
    expect(uploadLink).toHaveTextContent("Upload source map");
    expect(uploadLink.getAttribute("href")).toBe(route.toString());

    // Top app frame is expanded by default and also offers the detail upload link.
    expect(
      screen.getByTestId("stack-frame-detail-upload-source-map"),
    ).toHaveAttribute("href", route.toString());
  });

  test("hides the upload banner when all stack frames are already source mapped", () => {
    const resolved: Array<ResolvedStackFrame> = [
      {
        ...MINIFIED_FRAMES[0]!,
        resolved: true,
        originalFileName: "src/checkout.ts",
        originalLineNumber: 42,
        originalColumnNumber: 8,
        originalFunctionName: "submitOrder",
      },
    ];

    render(
      <StackFrameViewer
        stackTrace={
          "TypeError: boom\n    at e (https://cdn.example.com/assets/app.min.js:1:4201)"
        }
        parsedFrames={JSON.stringify(MINIFIED_FRAMES)}
        resolvedFrames={resolved}
        sourceMapsRoute={
          new Route(`/dashboard/${PROJECT_ID}/exceptions/settings/source-maps`)
        }
      />,
    );

    expect(
      screen.queryByTestId("stack-trace-upload-source-map-banner"),
    ).not.toBeInTheDocument();
  });
});

describe("TraceSignals non-exemplar metrics, spike markers, and infra links (#11684)", () => {
  test("displays Service RED metrics, Host/Pod CPU & Memory, owning Pod/Host/DB links, and ?traceTime= marker even when 0 exemplars exist", async () => {
    const traceStart: Date = new Date("2026-10-20T12:00:00.000Z");
    const traceEnd: Date = new Date("2026-10-20T12:00:01.000Z");

    jest
      .spyOn(API, "post")
      .mockImplementation(async (args: Parameters<typeof API.post>[0]) => {
        if (args.url.toString().includes("/telemetry/metrics/for-trace")) {
          // Zero OTel exemplars!
          return new HTTPResponse(200, { items: [] }, {});
        }
        return new HTTPResponse(200, { sampleCount: 0 }, {});
      });

    jest.spyOn(AnalyticsModelAPI, "count").mockResolvedValue(0);
    jest.spyOn(AnalyticsModelAPI, "getList").mockResolvedValue({
      data: [
        {
          attributes: {
            "k8s.pod.name": "checkout-7d9f-abc",
            "k8s.cluster.name": "prod-us-east",
            "k8s.namespace.name": "payments",
            "host.name": "worker-node-1",
            "db.system.name": "postgresql",
            "server.address": "orders-db.internal",
            "server.port": 5432,
          },
        } as never,
      ],
      count: 1,
      skip: 0,
      limit: 20,
    });

    jest
      .spyOn(AnalyticsModelAPI, "aggregate")
      .mockImplementation(
        async (args: Parameters<typeof AnalyticsModelAPI.aggregate>[0]) => {
          const aggregateBy: {
            query?: { name?: string; statusCode?: number };
            aggregateColumnName?: string;
            aggregationType?: AggregationType;
          } = args.aggregateBy as {
            query?: { name?: string; statusCode?: number };
            aggregateColumnName?: string;
            aggregationType?: AggregationType;
          };
          if (aggregateBy.aggregationType === AggregationType.P95) {
            return {
              data: [{ timestamp: traceStart, value: 185_000_000 }],
            };
          }
          if (aggregateBy.query?.statusCode !== undefined) {
            return {
              data: [{ timestamp: traceStart, value: 12 }],
            };
          }
          if (aggregateBy.query?.name === "k8s.pod.cpu.utilization") {
            return {
              data: [{ timestamp: traceStart, value: 0.74 }],
            };
          }
          if (aggregateBy.query?.name === "k8s.pod.memory.usage") {
            return {
              data: [
                {
                  timestamp: traceStart,
                  value: 512 * 1024 * 1024,
                },
              ],
            };
          }
          if (aggregateBy.query?.name === "system.cpu.utilization") {
            return {
              data: [{ timestamp: traceStart, value: 0.61 }],
            };
          }
          if (aggregateBy.query?.name === "system.memory.utilization") {
            return {
              data: [{ timestamp: traceStart, value: 0.82 }],
            };
          }
          return {
            data: [{ timestamp: traceStart, value: 400 }],
          };
        },
      );

    jest
      .spyOn(ModelAPI, "getList")
      .mockImplementation(
        async (args: Parameters<typeof ModelAPI.getList>[0]) => {
          if (args.modelType === KubernetesCluster) {
            const cluster: KubernetesCluster = new KubernetesCluster();
            cluster._id = CLUSTER_ID;
            cluster.clusterIdentifier = "prod-us-east";
            return { data: [cluster], count: 1, skip: 0, limit: 1 };
          }
          if (args.modelType === Host) {
            const host: Host = new Host();
            host._id = HOST_ID;
            host.hostIdentifier = "worker-node-1";
            host.name = "worker-node-1";
            return { data: [host], count: 1, skip: 0, limit: 1 };
          }
          if (args.modelType === DatabaseServerEndpoint) {
            const ep: DatabaseServerEndpoint = new DatabaseServerEndpoint();
            ep.databaseServerId = new ObjectID(DB_ID);
            ep.endpoint = "orders-db.internal:5432";
            return { data: [ep], count: 1, skip: 0, limit: 1 };
          }
          if (args.modelType === InventoryItem) {
            return { data: [], count: 0, skip: 0, limit: 10 };
          }
          return { data: [], count: 0, skip: 0, limit: 10 };
        },
      );

    render(
      <MemoryRouter>
        <TraceSignals
          traceId={TRACE_ID}
          traceWindow={{ startTime: traceStart, endTime: traceEnd }}
          rootServiceId={SERVICE_ID}
          rootServiceName="checkout"
        />
      </MemoryRouter>,
    );

    fireEvent.click(screen.getByTestId("trace-signal-tab-metrics"));

    // 1. Service RED metrics are shown even with 0 exemplars.
    await waitFor(() => {
      expect(screen.getByTestId("trace-red-requests")).toHaveTextContent("400");
    });
    expect(screen.getByTestId("trace-red-error-rate")).toHaveTextContent("3");
    expect(screen.getByTestId("trace-red-p95-latency")).toHaveTextContent(
      "185",
    );

    // 2. Metric Explorer link preserves ?traceTime= & ?traceId= so spike is marked.
    const openExplorer: HTMLElement = screen.getByTestId(
      "trace-service-metrics-open-explorer",
    );
    const explorerHref: string = openExplorer.getAttribute("href") || "";
    expect(explorerHref).toContain(
      `traceTime=${encodeURIComponent(traceStart.toISOString())}`,
    );
    expect(explorerHref).toContain(`traceId=${TRACE_ID}`);

    // 3. Owning Kubernetes Pod, Host, and Database links resolve directly.
    const infraBox: HTMLElement = await screen.findByTestId(
      "trace-owning-infrastructure",
    );
    expect(
      within(infraBox).getByTestId("trace-infra-link-pod").getAttribute("href"),
    ).toContain(`/kubernetes/${CLUSTER_ID}/pods/checkout-7d9f-abc`);
    expect(
      within(infraBox)
        .getByTestId("trace-infra-link-host")
        .getAttribute("href"),
    ).toContain(`/host/${HOST_ID}`);
    expect(
      within(infraBox)
        .getByTestId("trace-infra-link-database")
        .getAttribute("href"),
    ).toContain(`/databases/${DB_ID}`);

    // 4. Host & Pod CPU/Memory readings render cleanly alongside the calm no-exemplars note.
    const infraMetrics: HTMLElement = await screen.findByTestId(
      "trace-infra-metrics",
    );
    expect(infraMetrics).toHaveTextContent("Pod CPU");
    expect(infraMetrics).toHaveTextContent("Pod Memory");
    expect(infraMetrics).toHaveTextContent("Host CPU");
    expect(infraMetrics).toHaveTextContent("Host Memory");
    expect(screen.getByTestId("trace-metrics-no-exemplars")).toHaveTextContent(
      "No metric datapoints reference this trace.",
    );
  });
});

describe("TelemetryPrivacyRulesHub (#11684)", () => {
  test("opens on the tab requested via ?tab=, switches across all 3 signal rule tables, and links to Data Security", () => {
    goTo(
      `/dashboard/${PROJECT_ID}/settings/telemetry-privacy-rules?tab=traces`,
    );
    const setQuerySpy: ReturnType<typeof jest.spyOn> = jest
      .spyOn(Navigation, "setQueryString")
      .mockImplementation(() => {});

    render(
      <MemoryRouter>
        <TelemetryPrivacyRulesHub
          pageRoute={
            new Route(
              `/dashboard/${PROJECT_ID}/settings/telemetry-privacy-rules`,
            )
          }
          currentProject={null}
          hasPaymentMethod={false}
        />
      </MemoryRouter>,
    );

    // Opened directly on Trace Scrub Rules tab via ?tab=traces
    expect(screen.getByTestId("mock-trace-scrub-rules")).toBeInTheDocument();
    expect(screen.getByTestId("telemetry-privacy-tab-traces")).toHaveAttribute(
      "aria-selected",
      "true",
    );

    // Switch to Metric Scrub & Drop Rules tab
    fireEvent.click(screen.getByTestId("telemetry-privacy-tab-metrics"));
    expect(
      screen.getByTestId("mock-metric-pipeline-rules"),
    ).toBeInTheDocument();
    expect(setQuerySpy).toHaveBeenCalledWith({ tab: "metrics" });

    // Switch to Log Scrub Rules tab
    fireEvent.click(screen.getByTestId("telemetry-privacy-tab-logs"));
    expect(screen.getByTestId("mock-log-scrub-rules")).toBeInTheDocument();
    expect(setQuerySpy).toHaveBeenCalledWith({ tab: "logs" });

    // Direct cross-link to Data Security > In Your Telemetry
    expect(
      screen
        .getByTestId("telemetry-privacy-open-data-security")
        .getAttribute("href"),
    ).toContain("/data-security/telemetry");
  });
});
