import { beforeAll, describe, expect, test } from "@jest/globals";
import AIInsightType from "Common/Types/AI/AIInsightType";
import Route from "Common/Types/API/Route";
import TimeRange from "Common/Types/Time/TimeRange";
import { LOG_INSIGHT_WINDOW_MINUTES } from "Common/Utils/Logs/LogInsight";
import MetricExplorerUrl, {
  SerializedMetricQuery,
} from "Common/Utils/Metrics/MetricExplorerUrl";
import { METRIC_INSIGHT_WINDOW_MINUTES } from "Common/Utils/Metrics/MetricInsight";
import type {
  AIInsightExplorerLink,
  AIInsightExplorerLinkInput,
  InsightDetectionWindow,
} from "../../FeatureSet/Dashboard/src/Utils/AIInsightExplorerLinks";

/*
 * The AI-insight -> explorer deep links: every deterministic detector maps
 * 1:1 to one explorer surface, scoped to the service / severity / metric
 * and the detection window the detector actually looked at. Each mapping is
 * exercised on its happy path, its degraded fallbacks (no service id, no
 * window anchor, no per-type essential field), and the malformed inputs a
 * JSON row can always carry — an unknown insight type must yield no action,
 * never a crash or a broken route.
 */

type LinksModule =
  typeof import("../../FeatureSet/Dashboard/src/Utils/AIInsightExplorerLinks");

let Links: LinksModule;

const LAST_SEEN: Date = new Date("2026-08-14T10:00:00.000Z");
const SERVICE_ID: string = "0195d6c1-0000-7000-8000-000000000001";
const EXCEPTION_ID: string = "0195d6c1-0000-7000-8000-0000000000ff";
const RESOURCE_ID: string = "0195d6c1-0000-7000-8000-0000000000aa";

/*
 * OTel names are free-form, so any of these can arrive as a service name,
 * metric name, or (malformed) exception id. The tilde entries are the
 * historic crasher: encodeURIComponent leaves "~" bare and Route's
 * character whitelist rejects it, so the old builder threw out of render.
 * The rest sweep every encoding branch — characters that percent-encode,
 * characters Route accepts raw, quoting/fallback branches of the traces
 * search-token grammar, multi-byte text, and control whitespace.
 */
import {
  SearchToken,
  SearchValueOperator,
  parseSearchQuery,
  parseSearchValue,
} from "Common/Types/Telemetry/TelemetrySearchQuery";

const URL_HOSTILE_VALUES: Array<string> = [
  "svc~canary",
  "~tilde-first",
  'quoted "eu west"',
  "spaces and 100%",
  "{braces}<angle>|pipe",
  "back\\slash `tick` ^caret",
  "plus+amp&eq=q?hash#",
  "emoji 🚀 café",
  "line\nbreak\ttab",
];

/*
 * Common/UI/Config reads `window` the moment it loads, and the link util
 * pulls it in transitively via RouteMap -> ProjectUtil, so the browser stub
 * has to exist before the deferred import runs. Same approach as
 * LogsCrossSignalPivot.test.ts.
 */
beforeAll(async () => {
  (globalThis as Record<string, unknown>)["window"] = {
    location: { pathname: "/", search: "", hash: "" },
    history: {
      state: null,
      replaceState: (): void => {
        // no-op; these tests never navigate.
      },
    },
  };

  for (const storageName of ["sessionStorage", "localStorage"]) {
    Object.defineProperty(globalThis, storageName, {
      value: {
        getItem: (): null => {
          return null;
        },
        setItem: (): void => {
          // no-op
        },
        removeItem: (): void => {
          // no-op
        },
      },
      configurable: true,
      writable: true,
    });
  }

  Links = await import(
    "../../FeatureSet/Dashboard/src/Utils/AIInsightExplorerLinks"
  );
});

/*
 * Split a built route at its "?" and hand back the query through
 * URLSearchParams — the exact single-decode every target explorer applies
 * (LogsViewer / TracesViewer / ExceptionsViewer readInitialUrlState, and
 * Navigation.getQueryStringByName for the metric explorer). Values that
 * were encoded exactly once therefore come back verbatim.
 */
function queryOf(route: { toString(): string }): URLSearchParams {
  const routeString: string = route.toString();
  const queryIndex: number = routeString.indexOf("?");

  return new URLSearchParams(
    queryIndex >= 0 ? routeString.substring(queryIndex + 1) : "",
  );
}

function pathOf(route: { toString(): string }): string {
  const routeString: string = route.toString();
  const queryIndex: number = routeString.indexOf("?");

  return queryIndex >= 0 ? routeString.substring(0, queryIndex) : routeString;
}

function input(
  overrides: Partial<AIInsightExplorerLinkInput> = {},
): AIInsightExplorerLinkInput {
  return {
    insightType: AIInsightType.ErrorLogSpike,
    lastSeenAt: LAST_SEEN,
    ...overrides,
  };
}

describe("getInsightDetectionWindow", () => {
  test("anchors every window at lastSeenAt with the per-type size", () => {
    const cases: Array<{ insightType: string; expectedStart: string }> = [
      {
        insightType: AIInsightType.ErrorLogSpike,
        expectedStart: "2026-08-14T09:00:00.000Z",
      },
      {
        insightType: AIInsightType.TraceLatencyRegression,
        expectedStart: "2026-08-14T09:00:00.000Z",
      },
      {
        insightType: AIInsightType.MetricDrift,
        expectedStart: "2026-07-31T10:00:00.000Z",
      },
      {
        insightType: AIInsightType.NewException,
        expectedStart: "2026-08-13T10:00:00.000Z",
      },
      {
        insightType: AIInsightType.ExceptionSpike,
        expectedStart: "2026-08-13T10:00:00.000Z",
      },
      // Both windows of the deploy, checked 30 to 90 minutes after it.
      {
        insightType: AIInsightType.DeployRegression,
        expectedStart: "2026-08-14T08:00:00.000Z",
      },
      // Logs' findings read one hour.
      {
        insightType: AIInsightType.LogErrorPattern,
        expectedStart: "2026-08-14T09:00:00.000Z",
      },
      {
        insightType: AIInsightType.LogMissingLogging,
        expectedStart: "2026-08-14T09:00:00.000Z",
      },
      {
        insightType: AIInsightType.LogNoisyPattern,
        expectedStart: "2026-08-14T09:00:00.000Z",
      },
    ];

    for (const testCase of cases) {
      const window: InsightDetectionWindow | null =
        Links.getInsightDetectionWindow({
          insightType: testCase.insightType,
          lastSeenAt: LAST_SEEN,
        });

      expect(window).not.toBeNull();
      expect(window!.startTime.toISOString()).toBe(testCase.expectedStart);
      expect(window!.endTime.toISOString()).toBe(LAST_SEEN.toISOString());
    }
  });

  test("the evidence's own spike window wins for ErrorLogSpike", () => {
    const window: InsightDetectionWindow | null =
      Links.getInsightDetectionWindow({
        insightType: AIInsightType.ErrorLogSpike,
        lastSeenAt: LAST_SEEN,
        spikeWindowMinutes: 30,
      });

    expect(window!.startTime.toISOString()).toBe("2026-08-14T09:30:00.000Z");
  });

  test("malformed spike-window minutes fall back to the default", () => {
    for (const spikeWindowMinutes of [0, -5, NaN, Infinity]) {
      const window: InsightDetectionWindow | null =
        Links.getInsightDetectionWindow({
          insightType: AIInsightType.ErrorLogSpike,
          lastSeenAt: LAST_SEEN,
          spikeWindowMinutes,
        });

      expect(window!.startTime.toISOString()).toBe("2026-08-14T09:00:00.000Z");
    }
  });

  test("accepts the ISO string a JSON row carries instead of a Date", () => {
    const window: InsightDetectionWindow | null =
      Links.getInsightDetectionWindow({
        insightType: AIInsightType.NewException,
        lastSeenAt: "2026-08-14T10:00:00.000Z",
      });

    expect(window!.endTime.toISOString()).toBe(LAST_SEEN.toISOString());
  });

  test("no anchor, an unparseable anchor, or an unknown type yields null", () => {
    expect(
      Links.getInsightDetectionWindow({
        insightType: AIInsightType.ErrorLogSpike,
      }),
    ).toBeNull();

    expect(
      Links.getInsightDetectionWindow({
        insightType: AIInsightType.ErrorLogSpike,
        lastSeenAt: "not-a-date",
      }),
    ).toBeNull();

    expect(
      Links.getInsightDetectionWindow({
        insightType: "SomeFutureDetector",
        lastSeenAt: LAST_SEEN,
      }),
    ).toBeNull();
  });
});

describe("buildInsightInvestigationLink — MetricDrift", () => {
  test("routes to the metric explorer with the metric name and both comparison weeks", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.MetricDrift,
          metricName: "cpu.usage",
        }),
      );

    expect(link).not.toBeNull();
    expect(link!.target).toBe("metrics");
    expect(link!.label).toBe("Investigate in Metrics");
    expect(link!.dropped).toEqual([]);
    expect(pathOf(link!.route)).toContain("/metrics/view");

    const query: URLSearchParams = queryOf(link!.route);

    // The exact parse the metric explorer applies to the param.
    const queries: Array<SerializedMetricQuery> =
      MetricExplorerUrl.parseMetricQueriesParam(query.get("metricQueries")!);

    expect(queries).toHaveLength(1);
    expect(queries[0]!.metricName).toBe("cpu.usage");
    expect(queries[0]!.attributes).toEqual({});

    expect(query.get("startTime")).toBe("2026-07-31T10:00:00.000Z");
    expect(query.get("endTime")).toBe("2026-08-14T10:00:00.000Z");
    // A pinned Custom window is absolute params only — no range token.
    expect(query.get("range")).toBeNull();
  });

  test("carries the service as the resource.service.name attribute filter", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.MetricDrift,
          metricName: "http.server.duration",
          serviceName: "checkout",
        }),
      );

    const queries: Array<SerializedMetricQuery> =
      MetricExplorerUrl.parseMetricQueriesParam(
        queryOf(link!.route).get("metricQueries")!,
      );

    expect(queries[0]!.attributes).toEqual({
      "resource.service.name": "checkout",
    });
  });

  test("no usable metric name means no action", () => {
    expect(
      Links.buildInsightInvestigationLink(
        input({ insightType: AIInsightType.MetricDrift }),
      ),
    ).toBeNull();
    expect(
      Links.buildInsightInvestigationLink(
        input({ insightType: AIInsightType.MetricDrift, metricName: "   " }),
      ),
    ).toBeNull();
  });

  test("a missing window anchor still builds a link, just without the pinned window", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink({
        insightType: AIInsightType.MetricDrift,
        metricName: "cpu.usage",
      });

    expect(link).not.toBeNull();

    const query: URLSearchParams = queryOf(link!.route);

    expect(query.get("metricQueries")).not.toBeNull();
    expect(query.get("startTime")).toBeNull();
    expect(query.get("endTime")).toBeNull();
  });
});

describe("buildInsightInvestigationLink — ErrorLogSpike", () => {
  test("routes to the logs explorer with Error/Fatal severities, service scope and the spike window", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          serviceName: "checkout",
          serviceId: SERVICE_ID,
        }),
      );

    expect(link).not.toBeNull();
    expect(link!.target).toBe("logs");
    expect(link!.label).toBe("Investigate in Logs");
    expect(link!.dropped).toEqual([]);
    expect(pathOf(link!.route)).toContain("/logs");

    const query: URLSearchParams = queryOf(link!.route);

    // The exact tuple shape LogsViewer.readInitialUrlState JSON.parses.
    const filters: Array<[string, Array<string>]> = JSON.parse(
      query.get("filters")!,
    );

    expect(filters).toEqual([
      ["severityText", ["Error", "Fatal"]],
      ["primaryEntityId", [SERVICE_ID]],
    ]);

    expect(query.get("range")).toBe(TimeRange.CUSTOM);
    expect(query.get("start")).toBe("2026-08-14T09:00:00.000Z");
    expect(query.get("end")).toBe("2026-08-14T10:00:00.000Z");
  });

  test("an unresolved service name degrades to a resource.service.name attribute filter", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(input({ serviceName: "checkout" }));

    const filters: Array<[string, Array<string>]> = JSON.parse(
      queryOf(link!.route).get("filters")!,
    );

    expect(filters).toEqual([
      ["severityText", ["Error", "Fatal"]],
      ["attributes.resource.service.name", ["checkout"]],
    ]);
    expect(link!.dropped).toEqual([]);
  });

  test("a project-wide spike (no service at all) still links, severity + window only", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(input({ spikeWindowMinutes: 30 }));

    const query: URLSearchParams = queryOf(link!.route);
    const filters: Array<[string, Array<string>]> = JSON.parse(
      query.get("filters")!,
    );

    expect(filters).toEqual([["severityText", ["Error", "Fatal"]]]);
    expect(query.get("start")).toBe("2026-08-14T09:30:00.000Z");
  });

  test("no window anchor drops only the pinned range, never the link", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink({
        insightType: AIInsightType.ErrorLogSpike,
        serviceId: SERVICE_ID,
      });

    expect(link).not.toBeNull();

    const query: URLSearchParams = queryOf(link!.route);

    expect(query.get("range")).toBeNull();
    expect(query.get("start")).toBeNull();
    expect(link!.dropped).toEqual([]);
  });
});

describe("buildInsightInvestigationLink — TraceLatencyRegression", () => {
  test("routes to the traces explorer with service scope and the recent-p99 window", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.TraceLatencyRegression,
          serviceName: "checkout",
          serviceId: SERVICE_ID,
        }),
      );

    expect(link).not.toBeNull();
    expect(link!.target).toBe("traces");
    expect(link!.label).toBe("Investigate in Traces");
    expect(link!.dropped).toEqual([]);
    expect(pathOf(link!.route)).toContain("/traces");

    const query: URLSearchParams = queryOf(link!.route);

    // The pair shape TracesViewer.readInitialUrlState JSON.parses.
    const filters: Array<[string, string]> = JSON.parse(query.get("filters")!);

    expect(filters).toEqual([["primaryEntityId", SERVICE_ID]]);
    expect(query.get("range")).toBe(TimeRange.CUSTOM);
    expect(query.get("start")).toBe("2026-08-14T09:00:00.000Z");
    expect(query.get("end")).toBe("2026-08-14T10:00:00.000Z");
  });

  test("an unresolved service name rides as an @resource.service.name search token", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.TraceLatencyRegression,
          serviceName: "checkout",
        }),
      );

    const query: URLSearchParams = queryOf(link!.route);

    expect(query.get("search")).toBe("@resource.service.name:checkout");
    expect(query.get("filters")).toBeNull();
    expect(link!.dropped).toEqual([]);
  });
});

describe("buildInsightInvestigationLink — DeployRegression", () => {
  test("routes to the traces explorer with the service, over both windows of the deploy", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.DeployRegression,
          serviceName: "checkout",
          serviceId: SERVICE_ID,
        }),
      );

    expect(link).not.toBeNull();
    expect(link!.target).toBe("traces");
    expect(link!.label).toBe("Investigate in Traces");
    expect(pathOf(link!.route)).toContain("/traces");

    const query: URLSearchParams = queryOf(link!.route);

    expect(JSON.parse(query.get("filters")!)).toEqual([
      ["primaryEntityId", SERVICE_ID],
    ]);
    expect(query.get("start")).toBe("2026-08-14T08:00:00.000Z");
    expect(query.get("end")).toBe("2026-08-14T10:00:00.000Z");
  });
});

describe("buildInsightInvestigationLink — NewException / ExceptionSpike", () => {
  test("links straight to the exception group when the insight stores its id", () => {
    for (const insightType of [
      AIInsightType.NewException,
      AIInsightType.ExceptionSpike,
    ]) {
      const link: AIInsightExplorerLink | null =
        Links.buildInsightInvestigationLink(
          input({
            insightType,
            telemetryExceptionId: EXCEPTION_ID,
            serviceName: "checkout",
          }),
        );

      expect(link).not.toBeNull();
      expect(link!.target).toBe("exceptions");
      expect(link!.label).toBe("View Exception Group");
      expect(link!.dropped).toEqual([]);
      expect(pathOf(link!.route)).toContain(`/exceptions/${EXCEPTION_ID}`);
      expect(link!.route.toString()).not.toContain("?");
    }
  });

  test("falls back to the exceptions list scoped to service + window, keeping closed groups visible", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.ExceptionSpike,
          serviceId: SERVICE_ID,
        }),
      );

    expect(link!.label).toBe("Investigate in Exceptions");
    expect(pathOf(link!.route)).toContain("/exceptions/unresolved");

    const query: URLSearchParams = queryOf(link!.route);

    expect(query.get("status")).toBe("all");

    // The pair shape ExceptionsViewer.readInitialUrlState JSON.parses.
    const filters: Array<[string, string]> = JSON.parse(query.get("filters")!);

    expect(filters).toEqual([["primaryEntityId", SERVICE_ID]]);
    expect(query.get("range")).toBe(TimeRange.CUSTOM);
    expect(query.get("start")).toBe("2026-08-13T10:00:00.000Z");
    expect(query.get("end")).toBe("2026-08-14T10:00:00.000Z");
    expect(link!.dropped).toEqual([]);
  });

  test("a service name that never resolved to an id is reported dropped, not compiled into a dead filter", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.NewException,
          serviceName: "checkout",
        }),
      );

    const query: URLSearchParams = queryOf(link!.route);

    expect(query.get("filters")).toBeNull();
    expect(query.get("status")).toBe("all");
    expect(link!.dropped).toEqual(["serviceIds"]);
  });

  test("with neither exception id nor window anchor the list link still builds", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink({
        insightType: AIInsightType.NewException,
      });

    expect(link).not.toBeNull();

    const query: URLSearchParams = queryOf(link!.route);

    expect(query.get("status")).toBe("all");
    expect(query.get("range")).toBeNull();
    expect(link!.dropped).toEqual([]);
  });
});

/*
 * An insight about something else than a service (issue #20532): its explorer
 * opens on that resource, by its ID. The resource is called like a service
 * throughout: no link asks for the telemetry of the service of that name.
 */
describe("buildInsightInvestigationLink — an insight about a resource that is no service", () => {
  const cluster: Partial<AIInsightExplorerLinkInput> = {
    serviceName: "checkout",
    resourceType: "ProxmoxCluster",
    resourceId: RESOURCE_ID,
  };

  test("a spike of error logs opens the cluster's logs", () => {
    const link: AIInsightExplorerLink = Links.buildInsightInvestigationLink(
      input(cluster),
    )!;

    expect(JSON.parse(queryOf(link.route).get("filters")!)).toEqual([
      ["severityText", ["Error", "Fatal"]],
      ["proxmoxClusterId", [RESOURCE_ID]],
    ]);
    expect(link.dropped).toEqual([]);
  });

  test("a slow function opens the function's traces, its name no search of theirs", () => {
    const link: AIInsightExplorerLink = Links.buildInsightInvestigationLink(
      input({
        ...cluster,
        insightType: AIInsightType.TraceLatencyRegression,
        resourceType: "ServerlessFunction",
      }),
    )!;
    const query: URLSearchParams = queryOf(link.route);

    expect(JSON.parse(query.get("filters")!)).toEqual([
      ["serverlessFunctionId", RESOURCE_ID],
    ]);
    expect(query.get("search")).toBeNull();
    expect(link.dropped).toEqual([]);
  });

  test("an exception without its group opens the web application's exceptions", () => {
    const link: AIInsightExplorerLink = Links.buildInsightInvestigationLink(
      input({
        ...cluster,
        insightType: AIInsightType.NewException,
        resourceType: "RumApplication",
      }),
    )!;

    expect(JSON.parse(queryOf(link.route).get("filters")!)).toEqual([
      ["rumApplicationId", RESOURCE_ID],
    ]);
    expect(link.dropped).toEqual([]);
  });

  test("a kind the explorers have no filter for goes by its ID alone", () => {
    const link: AIInsightExplorerLink = Links.buildInsightInvestigationLink(
      input({ ...cluster, resourceType: "NetworkDevice" }),
    )!;

    expect(JSON.parse(queryOf(link.route).get("filters")!)).toEqual([
      ["severityText", ["Error", "Fatal"]],
      ["primaryEntityId", [RESOURCE_ID]],
    ]);
  });

  test("the service of that name keeps its own", () => {
    const link: AIInsightExplorerLink = Links.buildInsightInvestigationLink(
      input({
        serviceName: "checkout",
        serviceId: SERVICE_ID,
        resourceType: "Service",
        resourceId: SERVICE_ID,
      }),
    )!;

    expect(JSON.parse(queryOf(link.route).get("filters")!)).toEqual([
      ["severityText", ["Error", "Fatal"]],
      ["primaryEntityId", [SERVICE_ID]],
    ]);
  });
});

describe("buildInsightInvestigationLink — unknown input", () => {
  test("an unknown or absent insight type yields no action rather than a crash", () => {
    expect(
      Links.buildInsightInvestigationLink(
        input({ insightType: "SomeFutureDetector" }),
      ),
    ).toBeNull();
    expect(
      Links.buildInsightInvestigationLink(input({ insightType: undefined })),
    ).toBeNull();
    expect(Links.buildInsightInvestigationLink({})).toBeNull();
  });

  test("every built route survives Route's character validation (single-encoded params)", () => {
    /*
     * Route's setter rejects raw spaces/quotes/braces outright — building
     * with a value that needs encoding would THROW here, not produce a
     * broken href. A service name with spaces and quotes exercises the
     * worst case through every target grammar.
     */
    const hostileName: string = 'checkout "eu west" 100%';

    Object.values(AIInsightType).forEach((insightType: AIInsightType) => {
      expect(() => {
        Links.buildInsightInvestigationLink(
          input({
            insightType,
            serviceName: hostileName,
            metricName: "cpu usage (5m)",
          }),
        );
      }).not.toThrow();
    });
  });
});

describe("buildInsightInvestigationLink — tilde-bearing content", () => {
  /*
   * "~" is the one character encodeURIComponent leaves bare that Route's
   * whitelist rejects, so before the builder escaped it these inputs threw
   * BadDataException out of the row renderer and took down the whole AI
   * Insights page.
   */
  test("ErrorLogSpike with an unresolved 'svc~canary' service builds a round-tripping logs link", () => {
    const build: () => AIInsightExplorerLink | null =
      (): AIInsightExplorerLink | null => {
        return Links.buildInsightInvestigationLink(
          input({ serviceName: "svc~canary" }),
        );
      };

    expect(build).not.toThrow();

    const link: AIInsightExplorerLink | null = build();

    expect(link).not.toBeNull();

    const filters: Array<[string, Array<string>]> = JSON.parse(
      queryOf(link!.route).get("filters")!,
    );

    expect(filters).toEqual([
      ["severityText", ["Error", "Fatal"]],
      ["attributes.resource.service.name", ["svc~canary"]],
    ]);
  });

  test("TraceLatencyRegression with 'svc~canary' keeps the search token intact", () => {
    const build: () => AIInsightExplorerLink | null =
      (): AIInsightExplorerLink | null => {
        return Links.buildInsightInvestigationLink(
          input({
            insightType: AIInsightType.TraceLatencyRegression,
            serviceName: "svc~canary",
          }),
        );
      };

    expect(build).not.toThrow();

    const link: AIInsightExplorerLink | null = build();

    expect(link).not.toBeNull();
    expect(queryOf(link!.route).get("search")).toBe(
      "@resource.service.name:svc~canary",
    );
  });

  test("MetricDrift with tildes in both names builds even when a service id is present", () => {
    /*
     * buildMetricExplorerRoute never takes a service id — it always embeds
     * the NAME as an attribute — so a stored telemetryServiceId did not
     * save a tilde-bearing service from the old throw.
     */
    [SERVICE_ID, undefined].forEach((serviceId: string | undefined) => {
      const build: () => AIInsightExplorerLink | null =
        (): AIInsightExplorerLink | null => {
          return Links.buildInsightInvestigationLink(
            input({
              insightType: AIInsightType.MetricDrift,
              metricName: "metric~name",
              serviceName: "svc~canary",
              serviceId,
            }),
          );
        };

      expect(build).not.toThrow();

      const link: AIInsightExplorerLink | null = build();

      expect(link).not.toBeNull();

      const queries: Array<SerializedMetricQuery> =
        MetricExplorerUrl.parseMetricQueriesParam(
          queryOf(link!.route).get("metricQueries")!,
        );

      expect(queries[0]!.metricName).toBe("metric~name");
      expect(queries[0]!.attributes).toEqual({
        "resource.service.name": "svc~canary",
      });
    });
  });

  test("a malformed telemetryExceptionId degrades to the scoped list, never a throw", () => {
    /*
     * The exception id rides in the route PATH, so Route's whitelist
     * applies to it raw — a malformed JSON value must fall through to the
     * list fallback instead of throwing out of populateRouteParams.
     */
    const build: () => AIInsightExplorerLink | null =
      (): AIInsightExplorerLink | null => {
        return Links.buildInsightInvestigationLink(
          input({
            insightType: AIInsightType.NewException,
            telemetryExceptionId: "bad id~{}",
            serviceId: SERVICE_ID,
          }),
        );
      };

    expect(build).not.toThrow();

    const link: AIInsightExplorerLink | null = build();

    expect(link).not.toBeNull();
    expect(link!.label).toBe("Investigate in Exceptions");

    const query: URLSearchParams = queryOf(link!.route);

    expect(query.get("status")).toBe("all");
    expect(JSON.parse(query.get("filters")!)).toEqual([
      ["primaryEntityId", SERVICE_ID],
    ]);
  });
});

/*
 * A service's exceptions with no stack trace (ExceptionMissingStackTrace,
 * Exceptions' AI section): its unresolved exceptions over the day the
 * finding read - what the finding counted.
 */
describe("buildInsightInvestigationLink — ExceptionMissingStackTrace", () => {
  test("opens the service's unresolved exceptions over the day the finding read", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.ExceptionMissingStackTrace,
          serviceId: SERVICE_ID,
          serviceName: "checkout",
        }),
      );

    expect(link).not.toBeNull();
    expect(link!.target).toBe("exceptions");
    expect(link!.label).toBe("Open in Exceptions");
    expect(link!.dropped).toEqual([]);
    expect(pathOf(link!.route)).toBe(
      "/dashboard/:projectId/exceptions/unresolved",
    );

    const query: URLSearchParams = queryOf(link!.route);

    expect(JSON.parse(query.get("filters")!)).toEqual([
      ["primaryEntityId", SERVICE_ID],
    ]);
    expect(query.get("range")).toBe(TimeRange.CUSTOM);
    expect(query.get("start")).toBe("2026-08-13T10:00:00.000Z");
    expect(query.get("end")).toBe("2026-08-14T10:00:00.000Z");
    // The unresolved ones: what the finding counted.
    expect(query.get("status")).toBeNull();
  });

  test("a service name that never resolved to an id is reported dropped", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.ExceptionMissingStackTrace,
          serviceName: "checkout",
        }),
      );

    expect(queryOf(link!.route).get("filters")).toBeNull();
    expect(link!.dropped).toEqual(["serviceIds"]);
  });

  test("with no window anchor the list link still builds, with no range", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink({
        insightType: AIInsightType.ExceptionMissingStackTrace,
        serviceId: SERVICE_ID,
      });

    expect(link).not.toBeNull();
    expect(queryOf(link!.route).get("range")).toBeNull();
  });

  test("its window is a day back from when the finding was last seen", () => {
    const window: InsightDetectionWindow | null =
      Links.getInsightDetectionWindow({
        insightType: AIInsightType.ExceptionMissingStackTrace,
        lastSeenAt: LAST_SEEN,
      });

    expect(window!.startTime.toISOString()).toBe("2026-08-13T10:00:00.000Z");
    expect(window!.endTime.toISOString()).toBe(LAST_SEEN.toISOString());
  });
});

/*
 * Slow code a service's profiles show (ProfileHotspot): the Profiler on the
 * function, in the window it was found in.
 */
describe("buildInsightInvestigationLink — ProfileHotspot", () => {
  test("opens the Profiler on the service and the function, in the finding's window", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.ProfileHotspot,
          serviceId: SERVICE_ID,
          serviceName: "checkout",
          profile: {
            functionName: "OrderParser.parse",
            fileName: "src/orders/parser.ts",
            profileType: "wall",
            windowStartTime: "2026-08-14T09:00:00.000Z",
            windowEndTime: "2026-08-14T10:00:00.000Z",
          },
        }),
      );

    expect(link).not.toBeNull();
    expect(link!.target).toBe("profiles");
    expect(link!.label).toBe("Open in Profiles");
    expect(link!.dropped).toEqual([]);
    expect(link!.route.toString().split("?")[0]).toBe(
      "/dashboard/:projectId/profiles",
    );

    const query: URLSearchParams = queryOf(link!.route);

    expect(query.get("serviceId")).toBe(SERVICE_ID);
    expect(query.get("function")).toBe("OrderParser.parse");
    expect(query.get("file")).toBe("src/orders/parser.ts");
    expect(query.get("profileType")).toBe("wall");
    expect(query.get("startTime")).toBe("2026-08-14T09:00:00.000Z");
    expect(query.get("endTime")).toBe("2026-08-14T10:00:00.000Z");
  });

  test("without the function's evidence (a list row), the service's profiles", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.ProfileHotspot,
          serviceId: SERVICE_ID,
        }),
      );

    const query: URLSearchParams = queryOf(link!.route);

    expect(query.get("serviceId")).toBe(SERVICE_ID);
    expect(query.get("function")).toBeNull();
    expect(query.get("startTime")).toBeNull();
  });

  test("a window that does not hold together is left out, never thrown on", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.ProfileHotspot,
          serviceId: SERVICE_ID,
          profile: {
            functionName: "f",
            windowStartTime: "2026-08-14T10:00:00.000Z",
            windowEndTime: "2026-08-14T09:00:00.000Z",
          },
        }),
      );

    const query: URLSearchParams = queryOf(link!.route);

    expect(query.get("function")).toBe("f");
    expect(query.get("startTime")).toBeNull();
    expect(query.get("endTime")).toBeNull();
  });
});

/*
 * Traces' findings (TraceSlowOperation, TraceFailingOperation,
 * TraceMissingTracing): the traces explorer on the service and the
 * operation, in the hour the finding was read in - only the failed spans of
 * a failing operation, or of one whose failures say nothing about why.
 */
describe("buildInsightInvestigationLink — Traces' findings", () => {
  const TRACE_WINDOW: {
    windowStartTime: string;
    windowEndTime: string;
  } = {
    windowStartTime: "2026-08-14T09:00:00.000Z",
    windowEndTime: "2026-08-14T10:00:00.000Z",
  };

  test("a slow operation: its spans in its service, in the hour it was found in", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.TraceSlowOperation,
          serviceId: SERVICE_ID,
          trace: { operationName: "GET /orders", ...TRACE_WINDOW },
        }),
      );

    expect(link).not.toBeNull();
    expect(link!.target).toBe("traces");
    expect(link!.label).toBe("Open in Traces");
    expect(link!.dropped).toEqual([]);
    expect(pathOf(link!.route)).toBe("/dashboard/:projectId/traces");

    const query: URLSearchParams = queryOf(link!.route);

    expect(JSON.parse(query.get("filters") || "[]")).toEqual([
      ["primaryEntityId", SERVICE_ID],
      ["name", "GET /orders"],
    ]);
    expect(query.get("range")).toBe(TimeRange.CUSTOM);
    expect(query.get("start")).toBe(TRACE_WINDOW.windowStartTime);
    expect(query.get("end")).toBe(TRACE_WINDOW.windowEndTime);
    /*
     * The operation can be a database query or an outbound call, which the
     * explorer's default (entry spans) does not list: every span.
     */
    expect(query.get("spanType")).toBe("all");
  });

  test("a finding without an operation opens the explorer's own default span type", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.TraceMissingTracing,
          serviceId: SERVICE_ID,
          trace: { gap: "NoChildSpans", ...TRACE_WINDOW },
        }),
      );

    expect(queryOf(link!.route).get("spanType")).toBeNull();
  });

  test("a failing operation, or failures that say nothing: only its failed spans", () => {
    for (const data of [
      { insightType: AIInsightType.TraceFailingOperation, gap: undefined },
      {
        insightType: AIInsightType.TraceMissingTracing,
        gap: "SilentFailures",
      },
    ]) {
      const link: AIInsightExplorerLink | null =
        Links.buildInsightInvestigationLink(
          input({
            insightType: data.insightType,
            serviceId: SERVICE_ID,
            trace: {
              operationName: "POST /checkout",
              gap: data.gap,
              ...TRACE_WINDOW,
            },
          }),
        );

      expect(JSON.parse(queryOf(link!.route).get("filters") || "[]")).toEqual([
        ["primaryEntityId", SERVICE_ID],
        ["name", "POST /checkout"],
        ["statusCode", "2"],
      ]);
    }
  });

  test("a service with no spans inside its requests: the service's spans, no operation", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.TraceMissingTracing,
          serviceId: SERVICE_ID,
          trace: { gap: "NoChildSpans", ...TRACE_WINDOW },
        }),
      );

    expect(JSON.parse(queryOf(link!.route).get("filters") || "[]")).toEqual([
      ["primaryEntityId", SERVICE_ID],
    ]);
  });

  test("without its evidence (a list row), the hour before it was last seen", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.TraceSlowOperation,
          serviceId: SERVICE_ID,
        }),
      );

    const query: URLSearchParams = queryOf(link!.route);

    expect(query.get("start")).toBe("2026-08-14T09:00:00.000Z");
    expect(query.get("end")).toBe(LAST_SEEN.toISOString());
  });

  test("a service whose id is unknown rides as its resource.service.name search token", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.TraceSlowOperation,
          serviceName: "checkout",
          trace: { operationName: "GET /orders", ...TRACE_WINDOW },
        }),
      );

    const query: URLSearchParams = queryOf(link!.route);

    expect(query.get("search")).toContain("@resource.service.name:checkout");
    expect(JSON.parse(query.get("filters") || "[]")).toEqual([
      ["name", "GET /orders"],
    ]);
  });

  test("a window that does not hold together falls back to the detection hour, never a throw", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.TraceFailingOperation,
          serviceId: SERVICE_ID,
          trace: {
            operationName: "x",
            windowStartTime: "2026-08-14T10:00:00.000Z",
            windowEndTime: "not a date",
          },
        }),
      );

    expect(queryOf(link!.route).get("end")).toBe(LAST_SEEN.toISOString());
  });
});

/*
 * Logs' findings (LogErrorPattern, LogMissingLogging, LogNoisyPattern): the
 * logs explorer on the service, in the hour the finding was read in, with
 * the message's own words as a contains-match chip - at Error and Fatal for
 * an error log, at the severities it was logged at for a noisy one. A
 * failure that writes no log line has no lines to show: it opens the
 * operation's failed spans in the traces explorer.
 */
describe("buildInsightInvestigationLink — Logs' findings", () => {
  const LOG_WINDOW: {
    windowStartTime: string;
    windowEndTime: string;
  } = {
    windowStartTime: "2026-08-14T09:00:00.000Z",
    windowEndTime: "2026-08-14T10:00:00.000Z",
  };

  test("an error log: the service's Error and Fatal lines holding the message's words, in its hour", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.LogErrorPattern,
          serviceId: SERVICE_ID,
          log: {
            kind: "Error",
            searchText: "Payment provider returned",
            severities: ["Error"],
            ...LOG_WINDOW,
          },
        }),
      );

    expect(link).not.toBeNull();
    expect(link!.target).toBe("logs");
    expect(link!.label).toBe("Open in Logs");
    expect(link!.dropped).toEqual([]);
    expect(pathOf(link!.route)).toBe("/dashboard/:projectId/logs");

    const query: URLSearchParams = queryOf(link!.route);

    expect(JSON.parse(query.get("filters")!)).toEqual([
      ["severityText", ["Error", "Fatal"]],
      ["primaryEntityId", [SERVICE_ID]],
      ["body", ["Payment provider returned"]],
    ]);
    expect(query.get("range")).toBe(TimeRange.CUSTOM);
    expect(query.get("start")).toBe(LOG_WINDOW.windowStartTime);
    expect(query.get("end")).toBe(LOG_WINDOW.windowEndTime);
  });

  test("a noisy log: its lines at the severities it was logged at", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.LogNoisyPattern,
          serviceId: SERVICE_ID,
          log: {
            kind: "Noisy",
            searchText: "cache hit for key",
            severities: ["Debug", "Information"],
            ...LOG_WINDOW,
          },
        }),
      );

    expect(JSON.parse(queryOf(link!.route).get("filters")!)).toEqual([
      ["severityText", ["Debug", "Information"]],
      ["primaryEntityId", [SERVICE_ID]],
      ["body", ["cache hit for key"]],
    ]);
  });

  test("no words to search by: the service's lines of the hour, at its severities", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.LogErrorPattern,
          serviceId: SERVICE_ID,
          log: { kind: "Error", ...LOG_WINDOW },
        }),
      );

    expect(JSON.parse(queryOf(link!.route).get("filters")!)).toEqual([
      ["severityText", ["Error", "Fatal"]],
      ["primaryEntityId", [SERVICE_ID]],
    ]);
  });

  test("logs with no trace context: the service's logs of the hour, nothing else", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.LogMissingLogging,
          serviceId: SERVICE_ID,
          log: {
            kind: "MissingLogging",
            gap: "NoTraceContext",
            // Never searched for: there is no message.
            searchText: "anything",
            ...LOG_WINDOW,
          },
        }),
      );

    expect(link!.target).toBe("logs");
    expect(JSON.parse(queryOf(link!.route).get("filters")!)).toEqual([
      ["primaryEntityId", [SERVICE_ID]],
    ]);
  });

  test("a failure that writes no log line: its failed spans, in Traces", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.LogMissingLogging,
          serviceId: SERVICE_ID,
          log: {
            kind: "MissingLogging",
            gap: "SilentFailures",
            operationName: "POST /checkout",
            ...LOG_WINDOW,
          },
        }),
      );

    expect(link!.target).toBe("traces");
    expect(link!.label).toBe("Open in Traces");
    expect(pathOf(link!.route)).toBe("/dashboard/:projectId/traces");

    const query: URLSearchParams = queryOf(link!.route);

    expect(JSON.parse(query.get("filters") || "[]")).toEqual([
      ["primaryEntityId", SERVICE_ID],
      ["name", "POST /checkout"],
      ["statusCode", "2"],
    ]);
    expect(query.get("start")).toBe(LOG_WINDOW.windowStartTime);
    expect(query.get("end")).toBe(LOG_WINDOW.windowEndTime);
  });

  test("without its evidence (a list row), the hour before it was last seen", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.LogNoisyPattern,
          serviceId: SERVICE_ID,
        }),
      );

    const query: URLSearchParams = queryOf(link!.route);

    expect(link!.target).toBe("logs");
    expect(query.get("start")).toBe("2026-08-14T09:00:00.000Z");
    expect(query.get("end")).toBe(LAST_SEEN.toISOString());
  });

  test("a window that does not hold together falls back to the detection hour", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.LogErrorPattern,
          serviceId: SERVICE_ID,
          log: {
            windowStartTime: "2026-08-14T10:00:00.000Z",
            windowEndTime: "2026-08-14T09:00:00.000Z",
          },
        }),
      );

    expect(queryOf(link!.route).get("start")).toBe("2026-08-14T09:00:00.000Z");
  });

  test("a service whose id is unknown rides as its resource.service.name chip", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.LogErrorPattern,
          serviceName: "checkout",
          log: { searchText: "card declined", ...LOG_WINDOW },
        }),
      );

    expect(JSON.parse(queryOf(link!.route).get("filters")!)).toEqual([
      ["severityText", ["Error", "Fatal"]],
      ["attributes.resource.service.name", ["checkout"]],
      ["body", ["card declined"]],
    ]);
  });

  test("the hour of a look is Logs' own (LOG_INSIGHT_WINDOW_MINUTES)", () => {
    expect(Links.LOG_FINDING_WINDOW_MINUTES).toBe(LOG_INSIGHT_WINDOW_MINUTES);
  });
});

describe("buildInsightInvestigationLink — Metrics' findings", () => {
  const METRIC_WINDOW: {
    windowStartTime: string;
    windowEndTime: string;
  } = {
    windowStartTime: "2026-08-14T09:00:00.000Z",
    windowEndTime: "2026-08-14T10:00:00.000Z",
  };

  test("a metric recording too many values, or with buckets that do not fit: the metric for its service, in its hour", () => {
    for (const insightType of [
      AIInsightType.MetricHighCardinality,
      AIInsightType.MetricHistogramBuckets,
    ]) {
      const link: AIInsightExplorerLink | null =
        Links.buildInsightInvestigationLink(
          input({
            insightType,
            serviceId: SERVICE_ID,
            metric: {
              metricName: "http.server.request.count",
              shape: "Attribute",
              ...METRIC_WINDOW,
            },
          }),
        );

      expect(link).not.toBeNull();
      expect(link!.target).toBe("metrics");
      expect(link!.label).toBe("Open in Metrics");
      expect(pathOf(link!.route)).toBe("/dashboard/:projectId/metrics/view");

      const query: URLSearchParams = queryOf(link!.route);
      const queries: Array<SerializedMetricQuery> =
        MetricExplorerUrl.parseMetricQueriesParam(query.get("metricQueries")!);

      expect(queries[0]!.metricName).toBe("http.server.request.count");
      expect(JSON.parse(query.get("services") || "[]")).toEqual([SERVICE_ID]);
      expect(new Date(query.get("startTime") || "").toISOString()).toBe(
        METRIC_WINDOW.windowStartTime,
      );
      expect(new Date(query.get("endTime") || "").toISOString()).toBe(
        METRIC_WINDOW.windowEndTime,
      );
    }
  });

  test("metric names with ids: the service's metric list, searched for what the names share", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.MetricHighCardinality,
          serviceId: SERVICE_ID,
          metric: {
            shape: "Name",
            namePattern: "job.{id}.duration",
            ...METRIC_WINDOW,
          },
        }),
      );

    expect(link!.label).toBe("Open in Metrics");
    expect(link!.dropped).toEqual([]);
    expect(pathOf(link!.route)).toBe("/dashboard/:projectId/metrics");

    const query: URLSearchParams = queryOf(link!.route);

    expect(query.get("search")).toBe(".duration");
    expect(JSON.parse(query.get("filters") || "[]")).toEqual([
      ["primaryEntityId", SERVICE_ID],
    ]);
    expect(query.get("range")).toBe(TimeRange.CUSTOM);
    expect(query.get("start")).toBe(METRIC_WINDOW.windowStartTime);
    expect(query.get("end")).toBe(METRIC_WINDOW.windowEndTime);
  });

  test("metric names with ids, of a service whose id is unknown: the search alone, the service said dropped", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.MetricHighCardinality,
          serviceName: "worker",
          metric: { shape: "Name", namePattern: "job.{id}.duration" },
        }),
      );

    expect(link!.dropped).toEqual(["serviceIds"]);
    expect(queryOf(link!.route).get("filters")).toBeNull();
  });

  test("a service with no metrics: its spans in Traces, in the hour it was found in", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.MetricMissingMetrics,
          serviceId: SERVICE_ID,
          metric: { kind: "MissingMetrics", ...METRIC_WINDOW },
        }),
      );

    expect(link!.target).toBe("traces");
    expect(link!.label).toBe("Open in Traces");
    expect(pathOf(link!.route)).toBe("/dashboard/:projectId/traces");

    const query: URLSearchParams = queryOf(link!.route);

    expect(JSON.parse(query.get("filters") || "[]")).toEqual([
      ["primaryEntityId", SERVICE_ID],
    ]);
    expect(query.get("start")).toBe(METRIC_WINDOW.windowStartTime);
    expect(query.get("end")).toBe(METRIC_WINDOW.windowEndTime);
  });

  test("a service that sends metrics but none for its requests: its spans in Traces too, in the hour it was found in", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.MetricMissingRequestMetrics,
          serviceId: SERVICE_ID,
          metric: { kind: "MissingRequestMetrics", ...METRIC_WINDOW },
        }),
      );

    expect(link!.target).toBe("traces");
    expect(link!.label).toBe("Open in Traces");
    expect(pathOf(link!.route)).toBe("/dashboard/:projectId/traces");

    const query: URLSearchParams = queryOf(link!.route);

    expect(JSON.parse(query.get("filters") || "[]")).toEqual([
      ["primaryEntityId", SERVICE_ID],
    ]);
    expect(query.get("start")).toBe(METRIC_WINDOW.windowStartTime);
    expect(query.get("end")).toBe(METRIC_WINDOW.windowEndTime);

    // Without its evidence, the hour before it was last seen, as the others.
    const row: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.MetricMissingRequestMetrics,
          serviceId: SERVICE_ID,
        }),
      );

    expect(queryOf(row!.route).get("start")).toBe("2026-08-14T09:00:00.000Z");
    expect(queryOf(row!.route).get("end")).toBe(LAST_SEEN.toISOString());
  });

  test("without its evidence (a list row), the hour before it was last seen", () => {
    expect(Links.METRIC_INSIGHT_WINDOW_MINUTES).toBe(
      METRIC_INSIGHT_WINDOW_MINUTES,
    );

    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.MetricMissingMetrics,
          serviceId: SERVICE_ID,
        }),
      );

    const query: URLSearchParams = queryOf(link!.route);

    expect(query.get("start")).toBe("2026-08-14T09:00:00.000Z");
    expect(query.get("end")).toBe(LAST_SEEN.toISOString());
  });

  test("a metric finding with no metric name to open is no action", () => {
    expect(
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.MetricHistogramBuckets,
          serviceId: SERVICE_ID,
          metric: { metricName: "  ", ...METRIC_WINDOW },
        }),
      ),
    ).toBeNull();
  });
});

describe("getMetricNamePatternSearch", () => {
  test("the longest stretch between the ids, separators kept", () => {
    expect(Links.getMetricNamePatternSearch("job.{id}.duration")).toBe(
      ".duration",
    );
    expect(Links.getMetricNamePatternSearch("orders_{id}_total")).toBe(
      "orders_",
    );
    expect(
      Links.getMetricNamePatternSearch("service.{id}.request.{id}.count"),
    ).toBe(".request.");
  });

  test("nothing long enough to find the names by: no search", () => {
    for (const pattern of [
      "{id}",
      "a.{id}",
      "{id}.x",
      "{id}{id}",
      "",
      undefined,
    ]) {
      expect(Links.getMetricNamePatternSearch(pattern)).toBeNull();
    }
  });
});

describe("getEvidenceWindow", () => {
  test("the hour the evidence was read in, when it says a whole one", () => {
    const window: InsightDetectionWindow | null = Links.getEvidenceWindow({
      windowStartTime: "2026-08-14T09:00:00.000Z",
      windowEndTime: "2026-08-14T10:00:00.000Z",
    });

    expect(window?.startTime.toISOString()).toBe("2026-08-14T09:00:00.000Z");
    expect(window?.endTime.toISOString()).toBe("2026-08-14T10:00:00.000Z");
  });

  test("none when it does not hold together", () => {
    for (const evidence of [
      {},
      { windowStartTime: "2026-08-14T09:00:00.000Z" },
      {
        windowStartTime: "2026-08-14T10:00:00.000Z",
        windowEndTime: "2026-08-14T09:00:00.000Z",
      },
      {
        windowStartTime: "2026-08-14T10:00:00.000Z",
        windowEndTime: "2026-08-14T10:00:00.000Z",
      },
      {
        windowStartTime: "not a date",
        windowEndTime: "2026-08-14T10:00:00.000Z",
      },
    ]) {
      expect(Links.getEvidenceWindow(evidence)).toBeNull();
    }
  });
});

describe("buildInsightInvestigationLink — URL-hostile character sweep", () => {
  test("every hostile value builds a usable link for every insight type — never a throw", () => {
    Object.values(AIInsightType).forEach((insightType: AIInsightType) => {
      URL_HOSTILE_VALUES.forEach((hostileValue: string) => {
        const build: () => AIInsightExplorerLink | null =
          (): AIInsightExplorerLink | null => {
            return Links.buildInsightInvestigationLink(
              input({
                insightType,
                serviceName: hostileValue,
                metricName: hostileValue,
                telemetryExceptionId: hostileValue,
              }),
            );
          };

        expect(build).not.toThrow();

        const link: AIInsightExplorerLink | null = build();

        expect(link).not.toBeNull();

        const query: URLSearchParams = queryOf(link!.route);

        switch (insightType) {
          /*
           * Metrics' findings open the metric explorer as a drift does: the
           * metric, and the service as its resource.service.name attribute
           * while its id is unknown.
           */
          case AIInsightType.DataDrift:
          case AIInsightType.MetricDrift:
          case AIInsightType.MetricHighCardinality:
          case AIInsightType.MetricHistogramBuckets: {
            const queries: Array<SerializedMetricQuery> =
              MetricExplorerUrl.parseMetricQueriesParam(
                query.get("metricQueries")!,
              );

            expect(queries[0]!.metricName).toBe(hostileValue);
            expect(queries[0]!.attributes).toEqual({
              "resource.service.name": hostileValue,
            });
            break;
          }

          case AIInsightType.ErrorLogSpike:
          case AIInsightType.LogErrorPattern:
          case AIInsightType.LogMissingLogging:
          case AIInsightType.LogNoisyPattern: {
            const filters: Array<[string, Array<string>]> = JSON.parse(
              query.get("filters")!,
            );

            /*
             * A ROUND TRIP, like the traces case below: the logs explorer
             * re-parses an `attributes.<key>` chip value with the search
             * grammar (applyLogsFacetFiltersToQuery), so the serializer
             * escapes it — a raw `~tilde-first` would come back as
             * "contains tilde-first" and `/api/*` as a wildcard. The chip
             * must parse back to an equality on the value it came from.
             */
            const serviceTuple: [string, Array<string>] | undefined =
              filters.find((tuple: [string, Array<string>]): boolean => {
                return tuple[0] === "attributes.resource.service.name";
              });

            expect(serviceTuple).toBeDefined();
            expect(serviceTuple![1]).toHaveLength(1);
            expect(parseSearchValue(serviceTuple![1][0]!)).toMatchObject({
              operator: SearchValueOperator.Equals,
              value: hostileValue,
            });
            break;
          }

          case AIInsightType.TraceLatencyRegression:
          case AIInsightType.DeployRegression:
          case AIInsightType.LlmBadAnswerSpike:
          case AIInsightType.LlmToolLoop:
          case AIInsightType.LlmCostRegression:
          case AIInsightType.FeatureFlagRegression:
          case AIInsightType.TraceSlowOperation:
          case AIInsightType.TraceFailingOperation:
          case AIInsightType.TraceMissingTracing:
          case AIInsightType.MetricMissingMetrics:
          case AIInsightType.MetricMissingRequestMetrics: {
            /*
             * (A service with no metrics, or none for its requests, opens
             * its spans: what they would measure.)
             *
             * The traces grammar carries the value in `search`, escaped
             * where a character would otherwise read as an operator, and
             * quarantines anything it still cannot express in `filters`.
             *
             * The assertion is a ROUND TRIP rather than a substring match:
             * a value carrying `*`, `~` or a quote is deliberately not
             * present verbatim, and requiring it to be would push the
             * builder back to emitting tokens that mean something other
             * than the value they came from.
             */
            const searchParam: string = query.get("search") || "";
            const filterTuples: Array<[string, string]> = JSON.parse(
              query.get("filters") || "[]",
            );

            const parsedValues: Array<string> = parseSearchQuery(
              searchParam,
            ).map((token: SearchToken) => {
              return token.predicate.value;
            });

            const carried: boolean =
              parsedValues.includes(hostileValue) ||
              filterTuples.some((tuple: [string, string]) => {
                /*
                 * A chip value is re-parsed by the same grammar when the
                 * explorer compiles its query, so the fallback carries an
                 * escaped token too — a raw `/api/*` would come back as a
                 * wildcard matching far more than the scope asked for.
                 */
                return parseSearchValue(tuple[1]).value === hostileValue;
              });

            expect(carried).toBe(true);
            break;
          }

          case AIInsightType.ProfileHotspot: {
            /*
             * The Profiler picks a service by its id alone: a finding that
             * names a service it cannot carry opens the Profiler's
             * overview, and says the service was dropped.
             */
            expect(link!.label).toBe("Open in Profiles");
            expect(link!.target).toBe("profiles");
            expect(query.get("serviceId")).toBeNull();
            expect(link!.dropped).toEqual(["serviceIds"]);
            break;
          }

          case AIInsightType.ExceptionMissingStackTrace: {
            /*
             * A service's exceptions with no stack trace: the list scoped
             * by the service's id, which a name never becomes - a name
             * with no id is reported dropped, not compiled into a dead
             * filter.
             */
            expect(link!.label).toBe("Open in Exceptions");
            expect(link!.target).toBe("exceptions");
            expect(query.get("filters")).toBeNull();
            expect(link!.dropped).toEqual(["serviceIds"]);
            break;
          }

          case AIInsightType.RumFrustrationSpike:
          case AIInsightType.RumWebVitalsRegression:
          case AIInsightType.ProductFunnelDrop: {
            expect(link!.label).toBe("Open in RUM");
            expect(link!.target).toBe("rum");
            expect(link!.dropped).toEqual(["serviceIds"]);
            break;
          }

          default: {
            /*
             * NewException / ExceptionSpike: a route-representable id
             * links to the group page, anything else falls back to the
             * scoped list — both are usable, neither throws.
             */
            expect(["View Exception Group", "Investigate in Exceptions"]) //
              .toContain(link!.label);
            break;
          }
        }
      });
    });
  });
});

describe("encodeRouteQueryParamValue", () => {
  test("escapes the tilde encodeURIComponent leaves bare", () => {
    expect(Links.encodeRouteQueryParamValue("svc~canary")).toBe("svc%7Ecanary");
    expect(Links.encodeRouteQueryParamValue("~~~")).toBe("%7E%7E%7E");
  });

  test("stays a single decode under the explorers' URLSearchParams parse", () => {
    for (const hostileValue of URL_HOSTILE_VALUES) {
      const params: URLSearchParams = new URLSearchParams(
        `v=${Links.encodeRouteQueryParamValue(hostileValue)}`,
      );

      expect(params.get("v")).toBe(hostileValue);
    }
  });

  test("output always lands inside Route's character whitelist", () => {
    // Pins the fix at its root: Route itself must accept every encoding.
    URL_HOSTILE_VALUES.forEach((hostileValue: string) => {
      expect(() => {
        new Route("/test").addQueryParams({
          v: Links.encodeRouteQueryParamValue(hostileValue),
        });
      }).not.toThrow();
    });
  });
});

describe("constants", () => {
  test("the degraded service scope rides the semconv resource attribute key", () => {
    /*
     * Pins the local literal to the ingest-side contract (and to
     * MetricsCrossSignalPivot.SERVICE_NAME_ATTRIBUTE_KEY, which carries
     * the same value — that module's import graph reaches ModelAPI's
     * React components, so the pure util deliberately does not import it).
     */
    expect(Links.SERVICE_NAME_ATTRIBUTE_KEY).toBe("resource.service.name");
    expect(Links.ERROR_LOG_SPIKE_SEVERITIES).toEqual(["Error", "Fatal"]);
  });
});

describe("buildMetricExplorerRoute", () => {
  test("null without a usable metric name", () => {
    expect(Links.buildMetricExplorerRoute({})).toBeNull();
    expect(Links.buildMetricExplorerRoute({ metricName: "  " })).toBeNull();
  });

  test("builds the same explorer view the MetricDrift investigate action uses", () => {
    const route: ReturnType<LinksModule["buildMetricExplorerRoute"]> =
      Links.buildMetricExplorerRoute({
        metricName: "cpu.usage",
        lastSeenAt: LAST_SEEN,
      });

    expect(route).not.toBeNull();
    expect(pathOf(route!)).toContain("/metrics/view");

    const query: URLSearchParams = queryOf(route!);
    const queries: Array<SerializedMetricQuery> =
      MetricExplorerUrl.parseMetricQueriesParam(query.get("metricQueries")!);

    expect(queries[0]!.metricName).toBe("cpu.usage");
    expect(query.get("startTime")).toBe("2026-07-31T10:00:00.000Z");
  });

  test("survives tilde-bearing metric and service names without a throw", () => {
    const build: () => ReturnType<
      LinksModule["buildMetricExplorerRoute"]
    > = (): ReturnType<LinksModule["buildMetricExplorerRoute"]> => {
      return Links.buildMetricExplorerRoute({
        metricName: "cpu~usage",
        serviceName: "svc~canary",
        lastSeenAt: LAST_SEEN,
      });
    };

    expect(build).not.toThrow();

    const route: ReturnType<LinksModule["buildMetricExplorerRoute"]> = build();

    expect(route).not.toBeNull();

    const queries: Array<SerializedMetricQuery> =
      MetricExplorerUrl.parseMetricQueriesParam(
        queryOf(route!).get("metricQueries")!,
      );

    expect(queries[0]!.metricName).toBe("cpu~usage");
    expect(queries[0]!.attributes).toEqual({
      "resource.service.name": "svc~canary",
    });
  });
});

describe("buildInsightInvestigationLink — RUM UX regression insights", () => {
  const rumAppId: string = "7e6a3c1a-1111-4222-8333-944455556666";
  const savedViewId: string = "8f0e1d2c-3b4a-4596-8877-665544332211";

  test("RumFrustrationSpike opens the RUM application Session Replay view", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.RumFrustrationSpike,
          rumFrustration: { rumApplicationId: rumAppId, route: "/checkout" },
        }),
      );

    expect(link).not.toBeNull();
    expect(link!.target).toBe("rum");
    expect(link!.label).toBe("Open in Session Replay");
    expect(pathOf(link!.route)).toContain(`/${rumAppId}/session-replay`);
    expect(link!.dropped).toEqual([]);
  });

  test("RumWebVitalsRegression opens the RUM application overview", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.RumWebVitalsRegression,
          rumWebVitals: {
            rumApplicationId: rumAppId,
            metricName: "web_vital.lcp",
          },
        }),
      );

    expect(link).not.toBeNull();
    expect(link!.target).toBe("rum");
    expect(link!.label).toBe("Open in RUM");
    expect(pathOf(link!.route)).toContain(`/${rumAppId}`);
    expect(link!.dropped).toEqual([]);
  });

  test("ProductFunnelDrop opens the RUM application Funnels view with saved view param when present", () => {
    const link: AIInsightExplorerLink | null =
      Links.buildInsightInvestigationLink(
        input({
          insightType: AIInsightType.ProductFunnelDrop,
          productFunnel: {
            rumApplicationId: rumAppId,
            savedViewId,
          },
        }),
      );

    expect(link).not.toBeNull();
    expect(link!.target).toBe("rum");
    expect(link!.label).toBe("Open in Funnels");
    expect(pathOf(link!.route)).toContain(
      `/${rumAppId}/product-analytics-funnels`,
    );
    expect(queryOf(link!.route).get("view")).toBe(savedViewId);
    expect(link!.dropped).toEqual([]);
  });
});
