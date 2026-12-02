/*
 * The evaluator's import chain pulls the native isolated-vm addon
 * (MonitorCriteriaEvaluator → VMAPI → VMRunner). Nothing under test here
 * touches the sandbox, so stub the module out before anything imports it.
 */
jest.mock("isolated-vm", () => {
  return {};
});

import MonitorCriteriaEvaluator, {
  TelemetryExplorerDeepLink,
} from "../../../../Server/Utils/Monitor/MonitorCriteriaEvaluator";
import MonitorMaintenanceSuppression, {
  MaintainedResourceKeys,
} from "../../../../Server/Utils/Monitor/MonitorMaintenanceSuppression";
import SeriesResourceLabels from "../../../../Server/Utils/Monitor/SeriesResourceLabels";
import { DashboardClientUrl } from "../../../../Server/EnvironmentConfig";
import Monitor from "../../../../Models/DatabaseModels/Monitor";
import AggregatedModel from "../../../../Types/BaseDatabase/AggregatedModel";
import InBetween from "../../../../Types/BaseDatabase/InBetween";
import Dictionary from "../../../../Types/Dictionary";
import FilterCondition from "../../../../Types/Filter/FilterCondition";
import { JSONObject } from "../../../../Types/JSON";
import {
  CheckOn,
  CriteriaFilter,
  EvaluateOverTimeType,
  FilterType,
} from "../../../../Types/Monitor/CriteriaFilter";
import MetricCriteriaContext from "../../../../Types/Monitor/MetricMonitor/MetricCriteriaContext";
import MetricMonitorResponse from "../../../../Types/Monitor/MetricMonitor/MetricMonitorResponse";
import MetricSeriesResult, {
  SeriesLabelAttributes,
} from "../../../../Types/Monitor/MetricMonitor/MetricSeriesResult";
import MonitorCriteria from "../../../../Types/Monitor/MonitorCriteria";
import MonitorCriteriaInstance from "../../../../Types/Monitor/MonitorCriteriaInstance";
import MonitorEvaluationSummary from "../../../../Types/Monitor/MonitorEvaluationSummary";
import MonitorStep from "../../../../Types/Monitor/MonitorStep";
import {
  MetricMonitorQueryLanguage,
  MonitorStepMetricMonitorUtil,
  PROMQL_METRIC_ALIAS,
} from "../../../../Types/Monitor/MonitorStepMetricMonitor";
import MonitorType from "../../../../Types/Monitor/MonitorType";
import ObjectID from "../../../../Types/ObjectID";
import ProbeApiIngestResponse, {
  PerSeriesCriteriaMatch,
} from "../../../../Types/Probe/ProbeApiIngestResponse";
import RollingTime from "../../../../Types/RollingTime/RollingTime";
import {
  SearchToken,
  SearchTokenType,
  parseSearchQuery,
} from "../../../../Types/Telemetry/TelemetrySearchQuery";
import { MarkdownText } from "../../../../Utils/Markdown/FeedMarkdown";
import MetricSeriesFingerprint from "../../../../Utils/Metrics/MetricSeriesFingerprint";
import { INHERITED_PROPERTY_NAMES } from "../../../Helpers/InheritedNames";
import { describe, expect, test } from "@jest/globals";

/*
 * A PROMQL MONITOR'S OPEN LOGS AND OPEN TRACES (#10559).
 *
 * A Metrics monitor written in PromQL names each series by its labels:
 * `windows_service_status{name="Spooler", resource_host_name="web-01"}`.
 * Its root cause's logs and traces links were scoped by those labels as if
 * they were attribute keys - logs whose `resource_host_name` is web-01,
 * traces searched for `@resource_host_name:web-01` - and no log line or
 * span has one: they carry `resource.host.name`. The worker now says which
 * attributes each series' labels came from (MetricSeriesResult
 * .labelAttributes), the links are scoped by those, and they say so.
 */

type EvaluatorPrivate = {
  buildLogsExplorerDeepLink: (input: {
    monitor: Monitor;
    ctx: MetricCriteriaContext;
    monitorStep?: MonitorStep | undefined;
    metricResponse?: MetricMonitorResponse | null | undefined;
  }) => TelemetryExplorerDeepLink | null;
  buildTracesExplorerDeepLink: (input: {
    monitor: Monitor;
    ctx: MetricCriteriaContext;
    monitorStep?: MonitorStep | undefined;
    metricResponse?: MetricMonitorResponse | null | undefined;
  }) => TelemetryExplorerDeepLink | null;
  formatScopeHint: (link: TelemetryExplorerDeepLink) => MarkdownText;
};

const Evaluator: EvaluatorPrivate =
  MonitorCriteriaEvaluator as unknown as EvaluatorPrivate;

const EXPRESSION: string = 'windows_service_status{name="Spooler"} != 4';
const BREACH_TIME: Date = new Date("2026-11-20T11:30:00.000Z");
const SERVICE_ID: string = "651a000000000000000000aa";

// The series the expression returned, by its labels.
const SPOOLER_LABELS: JSONObject = {
  name: "Spooler",
  resource_host_name: "web-01",
  startup_mode: "auto",
};

// And what the worker read them back to.
const SPOOLER_ATTRIBUTES: SeriesLabelAttributes = {
  attributes: {
    name: "Spooler",
    "resource.host.name": "web-01",
    startup_mode: "auto",
  },
  notCarried: [],
};

// The trace explorer's own field names, which a bare `name:` filters.
const TRACE_FIELD_KEYS: Set<string> = new Set<string>([
  "service",
  "status",
  "name",
  "trace",
  "span",
  "kind",
  "hasexception",
  "statusmessage",
  "duration",
]);

function promQLStep(telemetryServiceIds: Array<ObjectID> = []): MonitorStep {
  const step: MonitorStep = new MonitorStep();
  step.data!.metricMonitor = {
    queryLanguage: MetricMonitorQueryLanguage.PromQL,
    promQLQuery: EXPRESSION,
    metricViewConfig: { queryConfigs: [], formulaConfigs: [] },
    rollingTime: RollingTime.Past1Minute,
    telemetryServiceIds,
  };
  return step;
}

function builderStep(): MonitorStep {
  const step: MonitorStep = new MonitorStep();
  step.data!.metricMonitor = {
    metricViewConfig: { queryConfigs: [], formulaConfigs: [] },
    rollingTime: RollingTime.Past1Minute,
  };
  return step;
}

function monitorOf(): Monitor {
  const monitor: Monitor = new Monitor();
  monitor.projectId = ObjectID.generate();
  monitor.monitorType = MonitorType.Metrics;
  return monitor;
}

function contextOf(labels: JSONObject): MetricCriteriaContext {
  return {
    metricName: EXPRESSION,
    alias: PROMQL_METRIC_ALIAS,
    unit: null,
    aggregationType: null,
    isFormula: false,
    filterAttributes: {},
    groupBy: [],
    breachingSample: { value: 1, timestamp: BREACH_TIME, attributes: {} },
    seriesFingerprint: MetricSeriesFingerprint.computeFingerprint(labels),
    seriesLabels: labels,
  };
}

function responseOf(
  series: Array<{
    labels: JSONObject;
    labelAttributes?: unknown;
  }>,
): MetricMonitorResponse {
  return {
    projectId: ObjectID.generate(),
    monitorId: ObjectID.generate(),
    metricViewConfig:
      MonitorStepMetricMonitorUtil.getPromQLViewConfig(EXPRESSION),
    metricResult: [{ data: [] }],
    seriesBreakdown: series.map(
      (item: { labels: JSONObject; labelAttributes?: unknown }) => {
        return {
          fingerprint: MetricSeriesFingerprint.computeFingerprint(item.labels),
          labels: item.labels,
          aggregatedResults: [{ data: [] }],
          ...(item.labelAttributes !== undefined
            ? { labelAttributes: item.labelAttributes }
            : {}),
        } as unknown as MetricSeriesResult;
      },
    ),
  } as unknown as MetricMonitorResponse;
}

interface Links {
  logs: TelemetryExplorerDeepLink;
  traces: TelemetryExplorerDeepLink;
}

function linksOf(data: {
  labels: JSONObject;
  response?: MetricMonitorResponse | null | undefined;
  step?: MonitorStep | undefined;
}): Links {
  const input: {
    monitor: Monitor;
    ctx: MetricCriteriaContext;
    monitorStep: MonitorStep;
    metricResponse: MetricMonitorResponse | null | undefined;
  } = {
    monitor: monitorOf(),
    ctx: contextOf(data.labels),
    monitorStep: data.step || promQLStep(),
    metricResponse: data.response,
  };

  return {
    logs: Evaluator.buildLogsExplorerDeepLink(input)!,
    traces: Evaluator.buildTracesExplorerDeepLink(input)!,
  };
}

function paramsOf(link: TelemetryExplorerDeepLink): URLSearchParams {
  return new URLSearchParams(link.url.split("?")[1] || "");
}

function logsFiltersOf(
  link: TelemetryExplorerDeepLink,
): Array<[string, Array<string>]> {
  return JSON.parse(paramsOf(link).get("filters") || "[]");
}

function traceTokensOf(link: TelemetryExplorerDeepLink): Array<SearchToken> {
  return parseSearchQuery(paramsOf(link).get("search") || "", {
    knownFieldKeys: TRACE_FIELD_KEYS,
  });
}

describe("a PromQL series' Open logs", () => {
  test("is scoped by the attributes its labels came from, as logs store them", () => {
    const { logs } = linksOf({
      labels: SPOOLER_LABELS,
      response: responseOf([
        { labels: SPOOLER_LABELS, labelAttributes: SPOOLER_ATTRIBUTES },
      ]),
    });

    expect(logs.url.startsWith(`${DashboardClientUrl.toString()}/`)).toBe(true);
    expect(logsFiltersOf(logs)).toEqual([
      ["attributes.name", ["Spooler"]],
      ["attributes.resource.host.name", ["web-01"]],
      ["attributes.startup_mode", ["auto"]],
    ]);
    expect(paramsOf(logs).get("range")).toBe("Custom");
    expect(logs.dropped).toEqual([]);
    expect(logs.scopedBy).toEqual(SPOOLER_ATTRIBUTES.attributes);
  });

  test("never by a label's own name", () => {
    const { logs } = linksOf({
      labels: SPOOLER_LABELS,
      response: responseOf([
        { labels: SPOOLER_LABELS, labelAttributes: SPOOLER_ATTRIBUTES },
      ]),
    });

    expect(
      logsFiltersOf(logs).map((tuple: [string, Array<string>]) => {
        return tuple[0];
      }),
    ).not.toContain("attributes.resource_host_name");
  });

  test("and by the services the monitor reads, as before", () => {
    const { logs } = linksOf({
      labels: SPOOLER_LABELS,
      step: promQLStep([new ObjectID(SERVICE_ID)]),
      response: responseOf([
        { labels: SPOOLER_LABELS, labelAttributes: SPOOLER_ATTRIBUTES },
      ]),
    });

    expect(logsFiltersOf(logs)[0]).toEqual(["primaryEntityId", [SERVICE_ID]]);
  });

  test("the labels no attribute is behind are left out, and named", () => {
    const labels: JSONObject = {
      le: "0.5",
      resource_host_name: "web-01",
      team: "payments",
    };
    const { logs } = linksOf({
      labels,
      response: responseOf([
        {
          labels,
          labelAttributes: {
            attributes: { "resource.host.name": "web-01" },
            notCarried: ["le", "team"],
          },
        },
      ]),
    });

    expect(logsFiltersOf(logs)).toEqual([
      ["attributes.resource.host.name", ["web-01"]],
    ]);
    expect(logs.dropped).toEqual(["le", "team"]);
  });

  test("a series the worker did not read back is scoped by its window and services only, never its labels", () => {
    const { logs } = linksOf({
      labels: SPOOLER_LABELS,
      step: promQLStep([new ObjectID(SERVICE_ID)]),
      // A response from a worker before #10559 says nothing of them.
      response: responseOf([{ labels: SPOOLER_LABELS }]),
    });

    expect(logsFiltersOf(logs)).toEqual([["primaryEntityId", [SERVICE_ID]]]);
    expect(logs.dropped).toEqual([
      "name",
      "resource_host_name",
      "startup_mode",
    ]);
    expect(logs.scopedBy).toEqual({});
  });

  test.each([
    ["no response at all", null],
    ["a response without the series", responseOf([{ labels: { other: "x" } }])],
    [
      "label attributes that are not a map",
      responseOf([{ labels: SPOOLER_LABELS, labelAttributes: "web-01" }]),
    ],
    [
      "attributes that are a list",
      responseOf([
        {
          labels: SPOOLER_LABELS,
          labelAttributes: { attributes: ["web-01"], notCarried: [] },
        },
      ]),
    ],
    [
      "no list of what was not carried",
      responseOf([
        {
          labels: SPOOLER_LABELS,
          labelAttributes: { attributes: { name: "Spooler" } },
        },
      ]),
    ],
  ])("%s: no label is read as a key", (_name: string, response: unknown) => {
    const { logs, traces } = linksOf({
      labels: SPOOLER_LABELS,
      response: response as MetricMonitorResponse | null,
    });

    expect(paramsOf(logs).get("filters")).toBeNull();
    expect(paramsOf(traces).get("search")).toBeNull();
    expect(logs.dropped).toEqual([
      "name",
      "resource_host_name",
      "startup_mode",
    ]);
  });

  test("an attribute that is not text, or empty, is not a filter", () => {
    const { logs } = linksOf({
      labels: SPOOLER_LABELS,
      response: responseOf([
        {
          labels: SPOOLER_LABELS,
          labelAttributes: {
            attributes: {
              "resource.host.name": "web-01",
              name: 4,
              startup_mode: "",
            },
            notCarried: [7, "", "le"],
          },
        },
      ]),
    });

    expect(logsFiltersOf(logs)).toEqual([
      ["attributes.resource.host.name", ["web-01"]],
    ]);
    expect(logs.dropped).toEqual(["le"]);
  });

  test("a series with no labels is its window", () => {
    const { logs } = linksOf({
      labels: {},
      response: responseOf([
        { labels: {}, labelAttributes: { attributes: {}, notCarried: [] } },
      ]),
    });

    expect(paramsOf(logs).get("filters")).toBeNull();
    expect(paramsOf(logs).get("start")).toBe("2026-11-20T11:00:00.000Z");
    expect(logs.dropped).toEqual([]);
  });

  test.each(INHERITED_PROPERTY_NAMES)(
    "an attribute named %s is a filter like any other",
    (name: string) => {
      const attributes: Dictionary<string> = {};
      Object.defineProperty(attributes, name, {
        value: "v",
        enumerable: true,
        writable: true,
        configurable: true,
      });
      const labels: JSONObject = { label: "v" };

      const { logs } = linksOf({
        labels,
        response: responseOf([
          { labels, labelAttributes: { attributes, notCarried: [] } },
        ]),
      });

      expect(logsFiltersOf(logs)).toEqual([[`attributes.${name}`, ["v"]]]);
    },
  );
});

describe("a PromQL series' Open traces", () => {
  test("searches the attributes its labels came from", () => {
    const { traces } = linksOf({
      labels: SPOOLER_LABELS,
      response: responseOf([
        { labels: SPOOLER_LABELS, labelAttributes: SPOOLER_ATTRIBUTES },
      ]),
    });

    expect(paramsOf(traces).get("search")).toBe(
      "@name:Spooler @resource.host.name:web-01 @startup_mode:auto",
    );
    expect(traces.scopedBy).toEqual(SPOOLER_ATTRIBUTES.attributes);
  });

  test("a name label is the attribute called name, never the span's name", () => {
    const { traces } = linksOf({
      labels: SPOOLER_LABELS,
      response: responseOf([
        { labels: SPOOLER_LABELS, labelAttributes: SPOOLER_ATTRIBUTES },
      ]),
    });
    const tokens: Array<SearchToken> = traceTokensOf(traces);

    expect(
      tokens.filter((token: SearchToken): boolean => {
        return token.type !== SearchTokenType.Attribute;
      }),
    ).toEqual([]);
    expect(
      tokens.find((token: SearchToken): boolean => {
        return token.key === "name";
      })?.type,
    ).toBe(SearchTokenType.Attribute);
  });

  test("a name label with no attribute behind it is left out, not searched as the span's name", () => {
    const { traces } = linksOf({
      labels: SPOOLER_LABELS,
      response: responseOf([
        {
          labels: SPOOLER_LABELS,
          labelAttributes: {
            attributes: { "resource.host.name": "web-01" },
            notCarried: ["name", "startup_mode"],
          },
        },
      ]),
    });

    expect(paramsOf(traces).get("search")).toBe("@resource.host.name:web-01");
    expect(traces.dropped).toEqual(["name", "startup_mode"]);
  });
});

describe("a Builder monitor's links are as they were", () => {
  test("its series' labels are its attributes' keys, and it says nothing more", () => {
    const labels: JSONObject = { "resource.host.name": "web-01" };
    const { logs, traces } = linksOf({
      labels,
      step: builderStep(),
      response: responseOf([
        // Even a series that said otherwise: a Builder step reads its labels.
        { labels, labelAttributes: { attributes: {}, notCarried: [] } },
      ]),
    });

    expect(logsFiltersOf(logs)).toEqual([
      ["attributes.resource.host.name", ["web-01"]],
    ]);
    expect(paramsOf(traces).get("search")).toBe("@resource.host.name:web-01");
    expect(logs.scopedBy).toBeUndefined();
    expect(traces.scopedBy).toBeUndefined();
  });
});

describe("what a link says after it", () => {
  const hint: (link: Partial<TelemetryExplorerDeepLink>) => string = (
    link: Partial<TelemetryExplorerDeepLink>,
  ): string => {
    return Evaluator.formatScopeHint({
      url: "https://oneuptime.com/x",
      dropped: [],
      ...link,
    }).toString();
  };

  test("what it is scoped by, each attribute with its value", () => {
    expect(
      hint({
        scopedBy: { "resource.host.name": "web-01", name: "Spooler" },
      }),
    ).toBe(
      " _(scoped by `resource.host.name` = `web-01`, `name` = `Spooler`)_",
    );
  });

  test("and what it leaves out, each once", () => {
    expect(
      hint({
        scopedBy: { "resource.host.name": "web-01" },
        dropped: ["le", "team", "le"],
      }),
    ).toBe(
      " _(scoped by `resource.host.name` = `web-01`; not applied: `le`, `team`)_",
    );
  });

  test("scoped by nothing: what it leaves out, as every link says it", () => {
    expect(hint({ scopedBy: {}, dropped: ["resource_host_name"] })).toBe(
      " _(scope partially carried — not applied: `resource_host_name`)_",
    );
  });

  test("scoped by nothing and leaving nothing out: nothing", () => {
    expect(hint({ scopedBy: {} })).toBe("");
  });

  test("a link that says nothing of its scope says what it could not carry, as before", () => {
    expect(hint({ dropped: ["resource.container.name"] })).toBe(
      " _(scope partially carried — not applied: resource.container.name)_",
    );
    expect(hint({})).toBe("");
  });

  test("a value in backticks stays one value", () => {
    // A longer fence, padded, as CommonMark reads a span holding a backtick.
    expect(hint({ scopedBy: { "http.route": "/a`b" } })).toBe(
      " _(scoped by `http.route` = `` /a`b ``)_",
    );
  });
});

/*
 * Through the evaluator, as the worker's check reaches it: the whole
 * monitor's root cause, which the status change and its notifications
 * carry, and the series' own match, which its incident and alert are
 * opened from.
 */
describe("a PromQL check, evaluated", () => {
  const MINUTE: number = 60_000;

  function points(values: Array<number>): Array<AggregatedModel> {
    return values.map((value: number, index: number): AggregatedModel => {
      return {
        timestamp: new Date(BREACH_TIME.getTime() + index * MINUTE),
        value,
      } as AggregatedModel;
    });
  }

  function seriesOf(data: {
    labels: JSONObject;
    values: Array<number>;
    labelAttributes?: SeriesLabelAttributes | undefined;
  }): MetricSeriesResult {
    return {
      fingerprint: MetricSeriesFingerprint.computeFingerprint(data.labels),
      labels: data.labels,
      aggregatedResults: [{ data: points(data.values) }],
      ...(data.labelAttributes
        ? { labelAttributes: data.labelAttributes }
        : {}),
    };
  }

  function stepWith(data: {
    promQL: boolean;
    groupBy?: Array<string> | undefined;
  }): MonitorStep {
    const filter: CriteriaFilter = {
      checkOn: CheckOn.MetricValue,
      filterType: FilterType.LessThan,
      value: "4",
      metricMonitorOptions: {
        metricAlias: data.promQL ? PROMQL_METRIC_ALIAS : "a",
        metricAggregationType: EvaluateOverTimeType.AnyValue,
      },
    };
    const instance: MonitorCriteriaInstance = new MonitorCriteriaInstance();
    instance.data = {
      id: "stopped",
      name: "Spooler is not running",
      description: "",
      monitorStatusId: undefined,
      filterCondition: FilterCondition.All,
      filters: [filter],
      incidents: [],
      alerts: [],
      createAlerts: true,
      createIncidents: true,
      isEnabled: true,
    } as unknown as MonitorCriteriaInstance["data"];

    const criteria: MonitorCriteria = new MonitorCriteria();
    criteria.data = { monitorCriteriaInstanceArray: [instance] };

    const step: MonitorStep = new MonitorStep();
    step.data = {
      id: ObjectID.generate().toString(),
      monitorCriteria: criteria,
    } as unknown as MonitorStep["data"];
    step.data!.metricMonitor = data.promQL
      ? {
          queryLanguage: MetricMonitorQueryLanguage.PromQL,
          promQLQuery: EXPRESSION,
          metricViewConfig: { queryConfigs: [], formulaConfigs: [] },
          rollingTime: RollingTime.Past5Minutes,
        }
      : {
          metricViewConfig: {
            queryConfigs: [
              {
                metricAliasData: {
                  metricVariable: "a",
                  title: "Status",
                  description: undefined,
                  legend: undefined,
                  legendUnit: undefined,
                },
                metricQueryData: {
                  filterData: { metricName: "windows.service.status" },
                  groupByAttributeKeys: data.groupBy || [],
                },
              },
            ],
            formulaConfigs: [],
          },
          rollingTime: RollingTime.Past5Minutes,
        };

    return step;
  }

  async function evaluate(data: {
    step: MonitorStep;
    series: Array<MetricSeriesResult>;
    promQL: boolean;
  }): Promise<ProbeApiIngestResponse> {
    const monitor: Monitor = new Monitor();
    monitor._id = ObjectID.generate().toString();
    monitor.projectId = ObjectID.generate();
    monitor.monitorType = MonitorType.Metrics;
    monitor.name = "Windows services";

    const response: MetricMonitorResponse = {
      projectId: monitor.projectId,
      monitorId: new ObjectID(monitor._id),
      startAndEndDate: new InBetween<Date>(
        new Date(BREACH_TIME.getTime() - 5 * MINUTE),
        new Date(BREACH_TIME.getTime() + 5 * MINUTE),
      ),
      metricViewConfig: data.promQL
        ? MonitorStepMetricMonitorUtil.getPromQLViewConfig(EXPRESSION)
        : data.step.data!.metricMonitor!.metricViewConfig,
      metricResult: [
        {
          data: data.series.flatMap((item: MetricSeriesResult) => {
            return item.aggregatedResults[0]!.data;
          }),
        },
      ],
      seriesBreakdown: data.series,
      nativeUnitsByMetricName: {},
    };

    return await MonitorCriteriaEvaluator.processMonitorStep({
      dataToProcess: response,
      monitorStep: data.step,
      monitor: monitor,
      probeApiIngestResponse: {
        monitorId: new ObjectID(monitor._id),
        rootCause: null,
      },
      evaluationSummary: {
        criteriaResults: [],
        events: [],
      } as unknown as MonitorEvaluationSummary,
    });
  }

  const LINK: RegExp =
    /\[Open (logs|traces) in dashboard\]\(([^)\s]+)\)([^\n]*)/g;

  function linksIn(
    rootCause: string,
  ): Dictionary<{ params: URLSearchParams; after: string }> {
    const links: Dictionary<{ params: URLSearchParams; after: string }> = {};

    for (const match of rootCause.matchAll(LINK)) {
      links[match[1]!] = {
        params: new URLSearchParams(match[2]!.split("?")[1] || ""),
        after: match[3]!,
      };
    }

    return links;
  }

  test("the root cause's links are the breaching series' attributes, and say so", async () => {
    const result: ProbeApiIngestResponse = await evaluate({
      promQL: true,
      step: stepWith({ promQL: true }),
      series: [
        seriesOf({
          labels: SPOOLER_LABELS,
          values: [1, 1, 1],
          labelAttributes: SPOOLER_ATTRIBUTES,
        }),
        seriesOf({
          labels: { ...SPOOLER_LABELS, resource_host_name: "web-02" },
          values: [4, 4, 4],
          labelAttributes: {
            attributes: {
              ...SPOOLER_ATTRIBUTES.attributes,
              "resource.host.name": "web-02",
            },
            notCarried: [],
          },
        }),
      ],
    });

    expect(result.criteriaMetId).toBe("stopped");

    const links: Dictionary<{ params: URLSearchParams; after: string }> =
      linksIn(result.rootCause!);

    expect(JSON.parse(links["logs"]!.params.get("filters")!)).toEqual([
      ["attributes.name", ["Spooler"]],
      ["attributes.resource.host.name", ["web-01"]],
      ["attributes.startup_mode", ["auto"]],
    ]);
    expect(links["traces"]!.params.get("search")).toBe(
      "@name:Spooler @resource.host.name:web-01 @startup_mode:auto",
    );

    for (const kind of ["logs", "traces"]) {
      expect(links[kind]!.after).toBe(
        " _(scoped by `name` = `Spooler`, `resource.host.name` = `web-01`, `startup_mode` = `auto`)_",
      );
    }

    expect(result.rootCause).not.toContain("resource_host_name%22");
  });

  test("the series' own match carries the attributes its incident is linked by", async () => {
    const result: ProbeApiIngestResponse = await evaluate({
      promQL: true,
      step: stepWith({ promQL: true }),
      series: [
        seriesOf({
          labels: SPOOLER_LABELS,
          values: [1, 1, 1],
          labelAttributes: SPOOLER_ATTRIBUTES,
        }),
      ],
    });

    const [match] = result.perSeriesMatches || [];

    expect(match!.labels).toEqual(SPOOLER_LABELS);
    expect(match!.attributes).toEqual(SPOOLER_ATTRIBUTES.attributes);
    expect(
      SeriesResourceLabels.extractResourceRefs(
        SeriesResourceLabels.identityOf(match!)!,
      ).hostNames,
    ).toEqual(["web-01"]);
    // By its labels, as before, it named no host.
    expect(
      SeriesResourceLabels.extractResourceRefs(match!.labels).hostNames,
    ).toEqual([]);
  });

  test("a series the worker said nothing of is matched by its labels, as before", async () => {
    const result: ProbeApiIngestResponse = await evaluate({
      promQL: true,
      step: stepWith({ promQL: true }),
      series: [seriesOf({ labels: SPOOLER_LABELS, values: [1, 1, 1] })],
    });

    const [match] = result.perSeriesMatches || [];

    expect(match!.attributes).toBeUndefined();
    expect(SeriesResourceLabels.identityOf(match!)).toBe(match!.labels);

    // And its links are its window: no label is read as a key.
    const links: Dictionary<{ params: URLSearchParams; after: string }> =
      linksIn(result.rootCause!);
    expect(links["logs"]!.params.get("filters")).toBeNull();
    expect(links["logs"]!.after).toBe(
      " _(scope partially carried — not applied: `name`, `resource_host_name`, `startup_mode`)_",
    );
  });

  test("a Builder monitor grouped by host: its match and its links are as they were", async () => {
    const labels: JSONObject = { "resource.host.name": "web-01" };
    const result: ProbeApiIngestResponse = await evaluate({
      promQL: false,
      step: stepWith({ promQL: false, groupBy: ["resource.host.name"] }),
      series: [seriesOf({ labels, values: [1, 1, 1] })],
    });

    const [match] = result.perSeriesMatches || [];

    expect(match!.attributes).toBeUndefined();
    expect(
      JSON.parse(linksIn(result.rootCause!)["logs"]!.params.get("filters")!),
    ).toEqual([["attributes.resource.host.name", ["web-01"]]]);
    expect(linksIn(result.rootCause!)["logs"]!.after).toBe("");
  });
});

describe("what a series is read by for the resources it is about", () => {
  function match(
    labels: JSONObject,
    attributes?: JSONObject,
  ): PerSeriesCriteriaMatch {
    return {
      criteriaMetId: "stopped",
      fingerprint: MetricSeriesFingerprint.computeFingerprint(labels),
      labels,
      rootCause: "- Status was 1.",
      ...(attributes ? { attributes } : {}),
    };
  }

  test("a PromQL series by its attributes, the same object each time", () => {
    const attributes: JSONObject = { "resource.host.name": "web-01" };
    const series: PerSeriesCriteriaMatch = match(
      { resource_host_name: "web-01" },
      attributes,
    );

    expect(SeriesResourceLabels.identityOf(series)).toBe(attributes);
    expect(SeriesResourceLabels.identityOf(series)).toBe(
      SeriesResourceLabels.identityOf(series),
    );
  });

  test("any other series by its labels", () => {
    const series: PerSeriesCriteriaMatch = match({
      "resource.host.name": "web-01",
    });

    expect(SeriesResourceLabels.identityOf(series)).toBe(series.labels);
  });

  test("a PromQL series none of whose labels were read back names no resource", () => {
    expect(
      SeriesResourceLabels.identityOf(
        match({ resource_host_name: "web-01" }, {}),
      ),
    ).toEqual({});
  });

  function maintainedHost(name: string): MaintainedResourceKeys {
    const ids: () => { ids: Set<string>; names: Set<string> } = () => {
      return { ids: new Set<string>(), names: new Set<string>() };
    };

    const keys: MaintainedResourceKeys = {
      hosts: ids(),
      dockerHosts: ids(),
      podmanHosts: ids(),
      kubernetesClusters: ids(),
      proxmoxClusters: ids(),
      openStackClouds: ids(),
      vmwareVCenters: ids(),
      cephClusters: ids(),
      storageArrays: ids(),
      xcpNgPools: ids(),
      dockerSwarmClusters: ids(),
      iotFleets: ids(),
      services: ids(),
      databaseServers: ids(),
      cloudResources: ids(),
    };
    keys.hosts.names.add(name);
    return keys;
  }

  test("maintenance on a host holds the PromQL series on it, by the attributes its labels came from", () => {
    const onWeb01: PerSeriesCriteriaMatch = match(
      { resource_host_name: "web-01", name: "Spooler" },
      { "resource.host.name": "web-01", name: "Spooler" },
    );
    const onWeb02: PerSeriesCriteriaMatch = match(
      { resource_host_name: "web-02", name: "Spooler" },
      { "resource.host.name": "web-02", name: "Spooler" },
    );

    expect(
      Array.from(
        MonitorMaintenanceSuppression.getSuppressedFingerprintsForMaintainedResources(
          {
            matchesPerSeries: [onWeb01, onWeb02],
            maintained: maintainedHost("web-01"),
          },
        ),
      ),
    ).toEqual([onWeb01.fingerprint]);
  });

  test("a PromQL series' labels alone never held it: the host is no key of theirs", () => {
    expect(
      MonitorMaintenanceSuppression.getSuppressedFingerprintsForMaintainedResources(
        {
          matchesPerSeries: [match({ resource_host_name: "web-01" })],
          maintained: maintainedHost("web-01"),
        },
      ).size,
    ).toBe(0);
  });

  test("a Builder series by its labels, as before", () => {
    const series: PerSeriesCriteriaMatch = match({
      "resource.host.name": "web-01",
    });

    expect(
      Array.from(
        MonitorMaintenanceSuppression.getSuppressedFingerprintsForMaintainedResources(
          { matchesPerSeries: [series], maintained: maintainedHost("web-01") },
        ),
      ),
    ).toEqual([series.fingerprint]);
  });
});
