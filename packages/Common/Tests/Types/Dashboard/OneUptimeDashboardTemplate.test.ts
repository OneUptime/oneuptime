import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  OwnInstrument,
  OwnInstrumentKind,
  prometheusSeriesNames,
  readOwnMetricInstruments,
} from "../../Helpers/OwnMetricInstruments";
import DashboardBaseComponent from "../../../Types/Dashboard/DashboardComponents/DashboardBaseComponent";
import DashboardComponentType from "../../../Types/Dashboard/DashboardComponentType";
import DashboardViewConfig from "../../../Types/Dashboard/DashboardViewConfig";
import {
  DashboardTemplate,
  DashboardTemplateCategory,
  DashboardTemplates,
  DashboardTemplateType,
  getTemplateConfig,
} from "../../../Types/Dashboard/DashboardTemplates";
import {
  SELF_MONITORING_ALERT_RULES,
  SelfMonitoringAlertRule,
} from "../../../Types/SelfMonitoring/SelfMonitoringAlertRules";

/*
 * The OneUptime template (#12833) is what the project that watches this
 * OneUptime is made with. It reads OneUptime's own metrics, so it is held
 * to them: each metric it reads is an instrument OneUptime's code makes
 * (OwnMetricInstruments), read as its kind is read, by attributes the docs
 * page (self-hosted/monitor-oneuptime, The metrics) lists for it. And each
 * metric the alerts to start from read is on it, so the dashboard, the
 * monitors and the page never disagree. A widget that names a metric by
 * another name than the code gives it stays empty, and says nothing.
 */

const DOCS_PAGE_FILE: string = path.resolve(
  __dirname,
  "../../../../App/FeatureSet/Docs/Content/en/self-hosted/monitor-oneuptime.md",
);

interface MetricRead {
  widget: string;
  metricName: string;
  aggregation: string;
  attributes: Array<string>;
}

const PERCENTILES: Array<string> = ["P50", "P75", "P90", "P95", "P99"];

const getConfig: () => DashboardViewConfig = (): DashboardViewConfig => {
  const config: DashboardViewConfig | null = getTemplateConfig(
    DashboardTemplateType.OneUptime,
  );

  expect(config).not.toBeNull();

  return config as DashboardViewConfig;
};

const readQuery: (
  widget: string,
  query: Record<string, unknown> | undefined,
) => MetricRead | null = (
  widget: string,
  query: Record<string, unknown> | undefined,
): MetricRead | null => {
  const queryData: Record<string, unknown> | undefined = query?.[
    "metricQueryData"
  ] as Record<string, unknown> | undefined;
  const filterData: Record<string, unknown> | undefined = queryData?.[
    "filterData"
  ] as Record<string, unknown> | undefined;

  if (!filterData || typeof filterData["metricName"] !== "string") {
    return null;
  }

  return {
    widget,
    metricName: filterData["metricName"] as string,
    aggregation: filterData["aggegationType"] as string,
    attributes: [
      ...Object.keys(
        (filterData["attributes"] as Record<string, string> | undefined) || {},
      ),
      ...((queryData?.["groupByAttributeKeys"] as Array<string> | undefined) ||
        []),
    ],
  };
};

// Every metric query of the template's Value and Chart widgets.
const readMetricReads: () => Array<MetricRead> = (): Array<MetricRead> => {
  return getConfig().components.flatMap(
    (component: DashboardBaseComponent): Array<MetricRead> => {
      const args: Record<string, unknown> = (component.arguments ||
        {}) as Record<string, unknown>;
      const widget: string = String(
        args["chartTitle"] || args["title"] || component.componentType,
      );
      const queries: Array<Record<string, unknown> | undefined> = [
        args["metricQueryConfig"] as Record<string, unknown> | undefined,
        ...((args["metricQueryConfigs"] as
          | Array<Record<string, unknown>>
          | undefined) || []),
      ];

      return queries
        .map(
          (query: Record<string, unknown> | undefined): MetricRead | null => {
            return readQuery(widget, query);
          },
        )
        .filter((read: MetricRead | null): read is MetricRead => {
          return read !== null;
        });
    },
  );
};

const instrumentsByName: () => Map<string, OwnInstrument> = (): Map<
  string,
  OwnInstrument
> => {
  const byName: Map<string, OwnInstrument> = new Map();

  for (const instrument of readOwnMetricInstruments()) {
    byName.set(instrument.name, instrument);
  }

  return byName;
};

// The attributes the docs page's table lists for a metric: its fourth cell.
const documentedAttributes: (page: string, metric: string) => Array<string> = (
  page: string,
  metric: string,
): Array<string> => {
  const row: string | undefined = page.split("\n").find((line: string) => {
    return line.startsWith(`| \`${metric}\` |`);
  });

  expect({ metric, documented: Boolean(row) }).toEqual({
    metric,
    documented: true,
  });

  const cells: Array<string> = (row as string).split(" | ");

  return Array.from((cells[3] || "").matchAll(/`([^`]+)`/g)).map(
    (match: RegExpMatchArray): string => {
      return match[1] as string;
    },
  );
};

describe("the OneUptime dashboard template", () => {
  test("is in the catalog under Monitoring & APM, named as the project's dashboard is", () => {
    const template: DashboardTemplate | undefined = (
      DashboardTemplates as Array<DashboardTemplate>
    ).find((candidate: DashboardTemplate): boolean => {
      return candidate.type === DashboardTemplateType.OneUptime;
    });

    expect(template).toBeDefined();
    expect(template!.name).toBe("OneUptime Dashboard");
    expect(template!.category).toBe(DashboardTemplateCategory.Monitoring);
  });

  test("reads only metrics OneUptime records, by the names its code gives them", () => {
    const reads: Array<MetricRead> = readMetricReads();
    const instruments: Map<string, OwnInstrument> = instrumentsByName();

    expect(reads.length).toBeGreaterThan(0);

    for (const read of reads) {
      expect({
        widget: read.widget,
        metric: read.metricName,
        recorded: instruments.has(read.metricName),
      }).toEqual({
        widget: read.widget,
        metric: read.metricName,
        recorded: true,
      });
    }
  });

  test("reads each metric as its kind is read: counters added up, histograms by percentile, gauges at their value", () => {
    const instruments: Map<string, OwnInstrument> = instrumentsByName();

    for (const read of readMetricReads()) {
      const kind: OwnInstrumentKind = instruments.get(read.metricName)!.kind;
      let allowed: Array<string>;

      switch (kind) {
        case OwnInstrumentKind.Counter:
        case OwnInstrumentKind.ObservableCounter:
          // Sent as deltas: each step's sum is what happened in it.
          allowed = ["Sum"];
          break;
        case OwnInstrumentKind.Histogram:
          allowed = PERCENTILES;
          break;
        default:
          // A value as it is now: added up, it would count each step again.
          allowed = ["Max", "Min", "Avg"];
      }

      expect({
        widget: read.widget,
        metric: read.metricName,
        aggregation: read.aggregation,
        readAsItsKindIs: allowed.includes(read.aggregation),
      }).toEqual({
        widget: read.widget,
        metric: read.metricName,
        aggregation: read.aggregation,
        readAsItsKindIs: true,
      });
    }
  });

  test("filters and groups each metric only by attributes the docs page lists for it", () => {
    const page: string = fs.readFileSync(DOCS_PAGE_FILE, "utf8");

    for (const read of readMetricReads()) {
      const documented: Array<string> = documentedAttributes(
        page,
        read.metricName,
      );

      for (const attribute of read.attributes) {
        // The service's own attributes, which every metric carries.
        if (attribute.startsWith("resource.")) {
          continue;
        }

        expect({
          metric: read.metricName,
          attribute,
          documented: documented.includes(attribute),
        }).toEqual({
          metric: read.metricName,
          attribute,
          documented: true,
        });
      }
    }
  });

  test("shows every metric the alerts to start from read, so a monitor's cause is on it", () => {
    const instruments: Map<string, OwnInstrument> = instrumentsByName();
    const seriesOnDashboard: Set<string> = new Set(
      readMetricReads().flatMap((read: MetricRead): Array<string> => {
        return prometheusSeriesNames(instruments.get(read.metricName)!);
      }),
    );

    for (const rule of SELF_MONITORING_ALERT_RULES as Array<SelfMonitoringAlertRule>) {
      const series: Array<string> = Array.from(
        rule.expr.matchAll(/([a-z_][a-z0-9_]*)\s*\{/g),
      ).map((match: RegExpMatchArray): string => {
        return match[1] as string;
      });

      expect(series.length).toBeGreaterThan(0);

      for (const name of series) {
        expect({
          alert: rule.alert,
          series: name,
          shown: seriesOnDashboard.has(name),
        }).toEqual({
          alert: rule.alert,
          series: name,
          shown: true,
        });
      }
    }
  });

  test("has a log widget for the errors OneUptime logged", () => {
    const logStreams: Array<DashboardBaseComponent> =
      getConfig().components.filter(
        (component: DashboardBaseComponent): boolean => {
          return component.componentType === DashboardComponentType.LogStream;
        },
      );

    expect(logStreams).toHaveLength(1);
    expect(
      (logStreams[0]!.arguments as Record<string, unknown>)["severityFilter"],
    ).toBe("Error");
  });
});
