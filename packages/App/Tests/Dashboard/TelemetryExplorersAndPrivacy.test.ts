import { beforeAll, describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import DashboardComponentType from "Common/Types/Dashboard/DashboardComponentType";
import DashboardChartComponent from "Common/Types/Dashboard/DashboardComponents/DashboardChartComponent";
import DashboardDataSourceChartComponent from "Common/Types/Dashboard/DashboardComponents/DashboardDataSourceChartComponent";
import DashboardLogChartComponent from "Common/Types/Dashboard/DashboardComponents/DashboardLogChartComponent";
import DashboardTextComponent from "Common/Types/Dashboard/DashboardComponents/DashboardTextComponent";
import DashboardTraceChartComponent from "Common/Types/Dashboard/DashboardComponents/DashboardTraceChartComponent";
import Route from "Common/Types/API/Route";
import URL from "Common/Types/API/URL";
import Dictionary from "Common/Types/Dictionary";
import { JSONObject } from "Common/Types/JSON";
import { PROJECT_METRICS_DATA_SOURCE_ID } from "Common/Types/DataSource/ProjectMetricsDataSource";
import { MetricChartType } from "Common/Types/Metrics/MetricQueryConfigData";
import RangeStartAndEndDateTime from "Common/Types/Time/RangeStartAndEndDateTime";
import TimeRange from "Common/Types/Time/TimeRange";
import ChartTimeReferenceLineProps from "Common/UI/Components/Charts/Types/TimeReferenceLineProps";
import type {
  TelemetryIncidentPrefill,
  TelemetryIncidentSignal,
} from "../../FeatureSet/Dashboard/src/Components/Telemetry/TelemetryIncidentPrefill";
import type { TraceMarkerContext } from "../../FeatureSet/Dashboard/src/Components/Metrics/Utils/TraceMetricMarker";
import type { TraceInfrastructureCues } from "../../FeatureSet/Dashboard/src/Utils/TraceOwningInfrastructure";

/*
 * REGRESSION SUITE FOR #11684:
 *   1. TelemetryIncidentPrefill (Declare Incident across all explorers)
 *   2. AddTelemetryToDashboardModal widget builders (Logs, Traces, PromQL, Metrics, Exceptions, Profiles)
 *   3. TraceMetricMarker (?traceTime= & ?traceId= spike highlighting on Metric Explorer)
 *   4. TraceOwningInfrastructure attribute cue extraction (Kubernetes Pod, Host, Database)
 *   5. TelemetryPrivacyRulesHub tab parsing & TelemetryScrubIt unified hub routes
 *   6. ProfileScopeBar TelemetryTimeRangePicker value conversion
 *   7. PromQL Monitor prefill & Exceptions ingestion budget banner wiring
 */

type IncidentPrefillModule =
  typeof import("../../FeatureSet/Dashboard/src/Components/Telemetry/TelemetryIncidentPrefill");
type TraceMarkerModule =
  typeof import("../../FeatureSet/Dashboard/src/Components/Metrics/Utils/TraceMetricMarker");
type TraceInfraModule =
  typeof import("../../FeatureSet/Dashboard/src/Utils/TraceOwningInfrastructure");
type ScrubItModule =
  typeof import("../../FeatureSet/Dashboard/src/Components/DataSecurity/TelemetryScrubIt");
type PrivacyHubModule =
  typeof import("../../FeatureSet/Dashboard/src/Components/Telemetry/TelemetryPrivacyRulesHub");
type AddModalModule =
  typeof import("../../FeatureSet/Dashboard/src/Components/Telemetry/AddTelemetryToDashboardModal");
type ProfileScopeBarModule =
  typeof import("../../FeatureSet/Dashboard/src/Components/Profiles/ProfileScopeBar");

let IncidentPrefill: IncidentPrefillModule;
let TraceMarker: TraceMarkerModule;
let TraceInfra: TraceInfraModule;
let ScrubIt: ScrubItModule;
let PrivacyHub: PrivacyHubModule;
let AddModal: AddModalModule;
let ProfileScope: ProfileScopeBarModule;

const SERVICE_UUID: string = "60000000-0000-4000-8000-0000000000a1";
const PROJECT_UUID: string = "50000000-0000-4000-8000-0000000000b2";

const DASHBOARD_SRC: string = path.join(
  __dirname,
  "..",
  "..",
  "FeatureSet",
  "Dashboard",
  "src",
);

function readDashboardSource(...parts: Array<string>): string {
  return fs.readFileSync(path.join(DASHBOARD_SRC, ...parts), "utf8");
}

beforeAll(async () => {
  (globalThis as Record<string, unknown>)["window"] = {
    location: {
      protocol: "https:",
      host: "oneuptime.test",
      hostname: "oneuptime.test",
      pathname: `/dashboard/${PROJECT_UUID}/logs`,
      search: "",
      hash: "",
      href: `https://oneuptime.test/dashboard/${PROJECT_UUID}/logs`,
    },
    history: {
      state: null,
      replaceState: (): void => {},
      pushState: (): void => {},
    },
  };

  for (const storageName of ["sessionStorage", "localStorage"]) {
    Object.defineProperty(globalThis, storageName, {
      value: {
        getItem: (): null => {
          return null;
        },
        setItem: (): void => {},
        removeItem: (): void => {},
      },
      configurable: true,
      writable: true,
    });
  }

  IncidentPrefill = await import(
    "../../FeatureSet/Dashboard/src/Components/Telemetry/TelemetryIncidentPrefill"
  );
  TraceMarker = await import(
    "../../FeatureSet/Dashboard/src/Components/Metrics/Utils/TraceMetricMarker"
  );
  TraceInfra = await import(
    "../../FeatureSet/Dashboard/src/Utils/TraceOwningInfrastructure"
  );
  ScrubIt = await import(
    "../../FeatureSet/Dashboard/src/Components/DataSecurity/TelemetryScrubIt"
  );
  PrivacyHub = await import(
    "../../FeatureSet/Dashboard/src/Components/Telemetry/TelemetryPrivacyRulesHub"
  );
  AddModal = await import(
    "../../FeatureSet/Dashboard/src/Components/Telemetry/AddTelemetryToDashboardModal"
  );
  ProfileScope = await import(
    "../../FeatureSet/Dashboard/src/Components/Profiles/ProfileScopeBar"
  );
});

describe("TelemetryIncidentPrefill (#11684)", () => {
  test.each<[TelemetryIncidentSignal, string]>([
    ["logs", "Logs Explorer"],
    ["metrics", "Metrics Explorer"],
    ["promql", "PromQL Explorer"],
    ["traces", "Traces Explorer"],
    ["trace", "Trace Detail"],
    ["exceptions", "Exceptions Explorer"],
    ["exception", "Exception Detail"],
    ["profiles", "Profiles Explorer"],
  ])(
    "builds a pre-filled incident URL for %s carrying service, context, and deep link",
    (signal: TelemetryIncidentSignal, expectedLabel: string) => {
      const route: string = IncidentPrefill.buildTelemetryIncidentUrl({
        currentUrl: URL.fromString(
          "https://oneuptime.test/dashboard/proj/logs",
        ),
        context: {
          signal,
          title: "Checkout latency spike",
          serviceId: SERVICE_UUID,
          serviceName: "checkout",
          summaryLines: ["**Query:** `status:error`"],
          explorerUrl: "https://oneuptime.test/dashboard/proj/logs?q=err",
        },
      }).toString();

      expect(route).toContain("/incidents/create?");
      expect(route).toContain(`serviceId=${SERVICE_UUID}`);
      const query: URLSearchParams = new URLSearchParams(
        route.split("?")[1] || "",
      );
      expect(query.get("title")).toBe("Checkout latency spike");
      const description: string = query.get("description") || "";
      expect(description).toContain(`Declared from ${expectedLabel}.`);
      expect(description).toContain("**Service:** checkout");
      expect(description).toContain("**Query:** `status:error`");
      expect(description).toContain(
        "[Open in OneUptime](https://oneuptime.test/dashboard/proj/logs?q=err)",
      );
    },
  );

  test("ignores invalid non-UUID serviceId and clamps long titles and descriptions", () => {
    const params: Dictionary<string> =
      IncidentPrefill.buildTelemetryIncidentQueryParams({
        signal: "logs",
        title: "x".repeat(300),
        serviceId: "not-a-uuid",
        summaryLines: ["y".repeat(2500)],
      });

    expect(params["serviceId"]).toBeUndefined();
    expect(params["title"]!.length).toBeLessThanOrEqual(
      IncidentPrefill.MAX_INCIDENT_PREFILL_TITLE_LENGTH,
    );
    expect(params["description"]!.length).toBeLessThanOrEqual(
      IncidentPrefill.MAX_INCIDENT_PREFILL_DESCRIPTION_LENGTH,
    );
  });

  test("applyTelemetryIncidentPrefill never overwrites template or alert-prefilled fields", () => {
    const prefill: TelemetryIncidentPrefill =
      IncidentPrefill.readTelemetryIncidentPrefill(
        (key: string): string | null => {
          if (key === "title") {
            return "From telemetry";
          }
          if (key === "description") {
            return "Telemetry description";
          }
          return null;
        },
      );

    const merged: JSONObject = IncidentPrefill.applyTelemetryIncidentPrefill(
      { title: "From incident template" },
      prefill,
    );

    expect(merged["title"]).toBe("From incident template");
    expect(merged["description"]).toBe("Telemetry description");
  });
});

describe("AddTelemetryToDashboardModal widget builders (#11684)", () => {
  test("builds LogChart, TraceChart, PromQL DataSourceChart, Metric Chart, Exception Chart, and Profile Summary widgets", () => {
    const logWidget: DashboardLogChartComponent = AddModal.buildLogChartWidget({
      title: "Checkout Errors",
      severityFilters: ["Error"],
      bodyContains: "timeout",
      attributeFilters: { "service.name": "checkout" },
    });
    expect(logWidget.componentType).toBe(DashboardComponentType.LogChart);
    expect(logWidget.arguments.title).toBe("Checkout Errors");
    expect(logWidget.arguments.severityFilters).toEqual(["Error"]);
    expect(logWidget.arguments.bodyContains).toBe("timeout");

    const traceWidget: DashboardTraceChartComponent =
      AddModal.buildTraceChartWidget({
        title: "Slow Checkout Spans",
        metric: "p95Duration",
        spanNameContains: "POST /checkout",
        includeChildSpans: false,
      });
    expect(traceWidget.componentType).toBe(DashboardComponentType.TraceChart);
    expect(traceWidget.arguments.metric).toBe("p95Duration");
    expect(traceWidget.arguments.spanNameContains).toBe("POST /checkout");

    const promqlWidget: DashboardDataSourceChartComponent =
      AddModal.buildPromQLChartWidget({
        query: "rate(http_requests_total[5m])",
        title: "Request Rate",
      });
    expect(promqlWidget.componentType).toBe(
      DashboardComponentType.DataSourceChart,
    );
    expect(promqlWidget.arguments.queries?.[0]!.dataSourceId).toBe(
      PROJECT_METRICS_DATA_SOURCE_ID,
    );
    expect(promqlWidget.arguments.queries?.[0]!.query).toBe(
      "rate(http_requests_total[5m])",
    );

    const metricWidget: DashboardChartComponent =
      AddModal.buildMetricChartWidget({
        metricName: "http.server.duration",
        attributes: { "service.name": "checkout" },
        chartType: MetricChartType.LINE,
      });
    expect(metricWidget.componentType).toBe(DashboardComponentType.Chart);
    expect(
      metricWidget.arguments.metricQueryConfig?.metricQueryData?.filterData
        ?.metricName,
    ).toBe("http.server.duration");

    const exceptionWidget: DashboardTraceChartComponent =
      AddModal.buildExceptionChartWidget({
        title: "TypeError count",
      });
    expect(exceptionWidget.componentType).toBe(
      DashboardComponentType.TraceChart,
    );
    expect(exceptionWidget.arguments.metric).toBe("errorCount");
    expect(exceptionWidget.arguments.includeChildSpans).toBe(true);

    const profileWidget: DashboardTextComponent =
      AddModal.buildProfileSummaryWidget({
        title: "checkout · CPU time",
        serviceName: "checkout",
        profileKindLabel: "CPU time",
        topFunctionName: "parseOrder",
        explorerUrl: "https://oneuptime.test/dashboard/proj/profiles",
      });
    expect(profileWidget.componentType).toBe(DashboardComponentType.Text);
    expect(profileWidget.arguments.isMarkdown).toBe(true);
    expect(profileWidget.arguments.text).toContain("parseOrder");
    expect(profileWidget.arguments.text).toContain(
      "https://oneuptime.test/dashboard/proj/profiles",
    );
  });
});

describe("TraceMetricMarker (#11684)", () => {
  test("parses ?traceTime= & ?traceId= into a vertical chart marker", () => {
    const marker: TraceMarkerContext | null =
      TraceMarker.parseTraceMarkerFromQuery((name: string): string | null => {
        if (name === TraceMarker.TRACE_TIME_QUERY_PARAM) {
          return "2026-10-20T12:34:56.000Z";
        }
        if (name === TraceMarker.TRACE_ID_QUERY_PARAM) {
          return "abc1234567890def";
        }
        return null;
      });

    expect(marker).not.toBeNull();
    expect(marker!.traceTime.toISOString()).toBe("2026-10-20T12:34:56.000Z");
    expect(marker!.traceId).toBe("abc1234567890def");

    let openedTraceRoute: string = "";
    const line: ChartTimeReferenceLineProps =
      TraceMarker.buildTraceTimeReferenceLine({
        marker: marker!,
        onOpenTrace: (route: Route): void => {
          openedTraceRoute = route.toString();
        },
      });
    expect(line.date.toISOString()).toBe("2026-10-20T12:34:56.000Z");
    expect(line.label).toContain("abc12345");
    line.onClick?.();
    expect(openedTraceRoute).toContain("/traces/view/abc1234567890def");
  });

  test("returns null for missing or invalid traceTime", () => {
    expect(
      TraceMarker.parseTraceMarkerFromQuery(() => {
        return null;
      }),
    ).toBeNull();
    expect(
      TraceMarker.parseTraceMarkerFromQuery(() => {
        return "not-a-timestamp";
      }),
    ).toBeNull();
  });
});

describe("TraceOwningInfrastructure cues (#11684)", () => {
  test("extracts and deduplicates Kubernetes Pod, Host, and Database cues from span attributes", () => {
    const cues: TraceInfrastructureCues =
      TraceInfra.collectTraceInfrastructureCues([
        {
          "k8s.pod.name": "checkout-7d9f-abc",
          "k8s.cluster.name": "prod-us-east",
          "k8s.namespace.name": "payments",
          "host.name": "ip-10-0-1-42",
        },
        {
          "resource.k8s.pod.name": "checkout-7d9f-abc",
          "resource.k8s.cluster.name": "prod-us-east",
          "db.system.name": "postgresql",
          "server.address": "orders-db.internal",
          "server.port": 5432,
        },
        {
          "db.system": "redis",
          "net.peer.name": "cache.prod.svc.cluster.local",
          "net.peer.port": 6379,
        },
      ]);

    expect(cues.pods).toEqual([
      {
        podName: "checkout-7d9f-abc",
        clusterName: "prod-us-east",
        namespace: "payments",
      },
    ]);
    expect(cues.hosts).toEqual(["ip-10-0-1-42"]);
    expect(cues.databases).toEqual([
      {
        dbSystem: "postgresql",
        serverAddress: "orders-db.internal",
        serverPort: 5432,
      },
      {
        dbSystem: "redis",
        serverAddress: "cache.prod.svc.cluster.local",
        serverPort: 6379,
      },
    ]);
  });
});

describe("Unified Telemetry Privacy Rules Hub & ScrubIt routes (#11684)", () => {
  test("parses tab query parameter cleanly", () => {
    expect(PrivacyHub.parseTelemetryPrivacyTab("logs")).toBe("logs");
    expect(PrivacyHub.parseTelemetryPrivacyTab("log")).toBe("logs");
    expect(PrivacyHub.parseTelemetryPrivacyTab("traces")).toBe("traces");
    expect(PrivacyHub.parseTelemetryPrivacyTab("trace")).toBe("traces");
    expect(PrivacyHub.parseTelemetryPrivacyTab("metrics")).toBe("metrics");
    expect(PrivacyHub.parseTelemetryPrivacyTab("metric")).toBe("metrics");
    expect(PrivacyHub.parseTelemetryPrivacyTab("unknown")).toBe("logs");
    expect(PrivacyHub.parseTelemetryPrivacyTab(null)).toBe("logs");
  });

  test("getPrivacyRulesHubRoute builds tabbed hub routes for every signal", () => {
    expect(ScrubIt.getPrivacyRulesHubRoute().toString()).toContain(
      "/settings/telemetry-privacy-rules",
    );
    expect(ScrubIt.getPrivacyRulesHubRoute("log").toString()).toContain(
      "/settings/telemetry-privacy-rules?tab=logs",
    );
    expect(ScrubIt.getPrivacyRulesHubRoute("trace").toString()).toContain(
      "/settings/telemetry-privacy-rules?tab=traces",
    );
    expect(ScrubIt.getPrivacyRulesHubRoute("metric").toString()).toContain(
      "/settings/telemetry-privacy-rules?tab=metrics",
    );
  });
});

describe("ProfileScopeBar time range conversion (#11684)", () => {
  test("maps standard presets and custom windows to TelemetryTimeRangePicker values", () => {
    expect(
      ProfileScope.toProfileTimeRangeValue({
        rangeMinutes: 15,
        customWindow: null,
      }).range,
    ).toBe(TimeRange.PAST_FIFTEEN_MINS);

    expect(
      ProfileScope.toProfileTimeRangeValue({
        rangeMinutes: 10080,
        customWindow: null,
      }).range,
    ).toBe(TimeRange.PAST_ONE_WEEK);

    const start: Date = new Date("2026-10-20T09:00:00.000Z");
    const end: Date = new Date("2026-10-20T11:30:00.000Z");
    const custom: RangeStartAndEndDateTime =
      ProfileScope.toProfileTimeRangeValue({
        rangeMinutes: 60,
        customWindow: { startTime: start, endTime: end },
      });

    expect(custom.range).toBe(TimeRange.CUSTOM);
    expect(custom.startAndEndDate?.startValue.toISOString()).toBe(
      start.toISOString(),
    );
    expect(custom.startAndEndDate?.endValue.toISOString()).toBe(
      end.toISOString(),
    );
  });
});

describe("Explorer parity wiring (#11684)", () => {
  test("Exceptions Layout mounts ingestion budget banners for Traces and Logs", () => {
    const layout: string = readDashboardSource("Pages/Exceptions/Layout.tsx");
    expect(layout).toContain("TelemetryIngestionBudgetExplorerBanner");
    expect(layout).toContain("ProductType.Traces");
    expect(layout).toContain("ProductType.Logs");
  });

  test("Monitor Create pre-seeds PromQL queries from ?promQL= links", () => {
    const createPage: string = readDashboardSource("Pages/Monitor/Create.tsx");
    expect(createPage).toContain('Navigation.getQueryStringByName("promQL")');
    expect(createPage).toContain("MetricMonitorQueryLanguage.PromQL");
  });

  test("LogTimeRangePicker delegates to shared TelemetryTimeRangePicker", () => {
    const picker: string = fs.readFileSync(
      path.join(
        __dirname,
        "..",
        "..",
        "..",
        "Common",
        "UI",
        "Components",
        "LogsViewer",
        "components",
        "LogTimeRangePicker.tsx",
      ),
      "utf8",
    );
    expect(picker).toContain("TelemetryTimeRangePicker");
  });
});
