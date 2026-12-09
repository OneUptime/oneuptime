import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import {
  OwnInstrument,
  prometheusSeriesNames,
  readOwnMetricInstruments,
} from "../../../Helpers/OwnMetricInstruments";
import { parseYaml } from "../../../Helpers/Yaml";
import {
  PromQLExpression,
  PromQLLabelMatcher,
  PromQLMatchType,
  PromQLNodeKind,
  PromQLVectorSelector,
} from "../../../../Utils/PromQL/PromQLAst";
import { parsePromQL } from "../../../../Utils/PromQL/PromQLParser";

/*
 * The Helm chart's alert rules (files/prometheus-rules.yaml) and Grafana
 * dashboard (files/grafana-dashboard.json) on OneUptime's own metrics, as
 * its Prometheus endpoint serves them (#12831). A query that names a metric
 * OneUptime does not record, or by another name than the endpoint gives it,
 * finds nothing and says nothing: the alert never fires, the panel stays
 * empty. So every query is parsed (with OneUptime's own PromQL parser), and
 * every metric it reads is held to an instrument OneUptime's code makes, by
 * the name the endpoint gives it (OwnMetricInstruments). A metric renamed in
 * the code fails here, with the queries that read it.
 *
 * The chart's own suite (HelmChart/Public/oneuptime/tests/metrics_test.yaml)
 * holds how they are rendered.
 */

const CHART_DIRECTORY: string = path.resolve(
  __dirname,
  "../../../../../..",
  "HelmChart",
  "Public",
  "oneuptime",
);

const RELEASE: string = "rel";
const NAMESPACE: string = "obs";

// Prometheus's own series, which every scrape has.
const PROMETHEUS_SERIES: Array<string> = ["up"];

const knownSeries: Set<string> = new Set([
  ...PROMETHEUS_SERIES,
  ...readOwnMetricInstruments().flatMap(
    (instrument: OwnInstrument): Array<string> => {
      return prometheusSeriesNames(instrument);
    },
  ),
]);

const selectorsOf: (
  expression: PromQLExpression,
) => Array<PromQLVectorSelector> = (
  expression: PromQLExpression,
): Array<PromQLVectorSelector> => {
  switch (expression.kind) {
    case PromQLNodeKind.VectorSelector:
      return [expression];
    case PromQLNodeKind.MatrixSelector:
      return [expression.vectorSelector];
    case PromQLNodeKind.Subquery:
    case PromQLNodeKind.Paren:
    case PromQLNodeKind.Unary:
      return selectorsOf(expression.expression);
    case PromQLNodeKind.Call:
      return expression.args.flatMap(selectorsOf);
    case PromQLNodeKind.Aggregate:
      return [
        ...selectorsOf(expression.expression),
        ...(expression.parameter ? selectorsOf(expression.parameter) : []),
      ];
    case PromQLNodeKind.Binary:
      return [...selectorsOf(expression.lhs), ...selectorsOf(expression.rhs)];
    default:
      return [];
  }
};

// The labels the expression's aggregations keep (by (...)).
const groupingLabelsOf: (expression: PromQLExpression) => Array<string> = (
  expression: PromQLExpression,
): Array<string> => {
  switch (expression.kind) {
    case PromQLNodeKind.Subquery:
    case PromQLNodeKind.Paren:
    case PromQLNodeKind.Unary:
      return groupingLabelsOf(expression.expression);
    case PromQLNodeKind.Call:
      return expression.args.flatMap(groupingLabelsOf);
    case PromQLNodeKind.Aggregate:
      return [
        ...(expression.without ? [] : expression.grouping),
        ...groupingLabelsOf(expression.expression),
      ];
    case PromQLNodeKind.Binary:
      return [
        ...groupingLabelsOf(expression.lhs),
        ...groupingLabelsOf(expression.rhs),
      ];
    default:
      return [];
  }
};

const matcherOf: (
  selector: PromQLVectorSelector,
  label: string,
) => PromQLLabelMatcher | undefined = (
  selector: PromQLVectorSelector,
  label: string,
): PromQLLabelMatcher | undefined => {
  return selector.matchers.find((matcher: PromQLLabelMatcher): boolean => {
    return matcher.name === label;
  });
};

// A text's every occurrence of one string, replaced.
const replaceEvery: (text: string, find: string, put: string) => string = (
  text: string,
  find: string,
  put: string,
): string => {
  return text.split(find).join(put);
};

/*
 * The selector the PrometheusRule's queries are narrowed with, as
 * oneuptime.metrics.ruleSelector (_metrics.tpl) renders it for RELEASE in
 * NAMESPACE.
 */
const renderRuleSelector: () => string = (): string => {
  const helpers: string = fs.readFileSync(
    path.join(
      CHART_DIRECTORY,
      "charts",
      "oneuptime-partials",
      "templates",
      "_metrics.tpl",
    ),
    "utf8",
  );
  const definition: RegExpMatchArray | null = helpers.match(
    /\{\{- define "oneuptime\.metrics\.ruleSelector" -\}\}\n(.+)\n\{\{- end \}\}/,
  );

  expect(definition).not.toBeNull();

  return replaceEvery(
    replaceEvery(
      (definition as RegExpMatchArray)[1] as string,
      "{{ .Release.Namespace }}",
      NAMESPACE,
    ),
    "{{ .Release.Name }}",
    RELEASE,
  );
};

interface AlertRule {
  alert: string;
  expr: string;
  for: string;
  labels: { severity: string };
  annotations: { summary: string; description: string; runbook_url: string };
}

const readRules: () => Array<AlertRule> = (): Array<AlertRule> => {
  const rendered: string = replaceEvery(
    fs.readFileSync(
      path.join(CHART_DIRECTORY, "files", "prometheus-rules.yaml"),
      "utf8",
    ),
    "ONEUPTIME_METRICS_SELECTOR",
    renderRuleSelector(),
  );
  const file: { groups: Array<{ name: string; rules: Array<AlertRule> }> } =
    parseYaml(rendered) as {
      groups: Array<{ name: string; rules: Array<AlertRule> }>;
    };

  expect(file.groups).toHaveLength(1);

  return file.groups[0]!.rules;
};

const DOCS_PAGE: string =
  "https://oneuptime.com/docs/self-hosted/monitor-oneuptime";

describe("the chart's alert rules on OneUptime's own metrics", () => {
  const rules: Array<AlertRule> = readRules();

  test("the selector placeholder becomes this release's namespace and metrics Services", () => {
    expect(renderRuleSelector()).toBe('namespace="obs", job=~"rel-.+-metrics"');
  });

  test("each has a name of its own, a severity, how long it must hold, and words for whoever it pages", () => {
    const names: Array<string> = rules.map((rule: AlertRule): string => {
      return rule.alert;
    });

    expect(new Set(names).size).toBe(names.length);

    for (const rule of rules) {
      expect(rule.alert).toMatch(/^OneUptime[A-Z][A-Za-z]+$/);
      expect(["critical", "warning"]).toContain(rule.labels.severity);
      expect(rule.for).toMatch(/^[0-9]+[smh]$/);
      expect(rule.annotations.summary.length).toBeGreaterThan(10);
      expect(rule.annotations.description.length).toBeGreaterThan(40);
      /*
       * The docs page's section on this alert, a heading named after it
       * (#12832); the App's MonitorOneUptimeDocsFacts holds that the page
       * has it.
       */
      expect(rule.annotations.runbook_url).toBe(
        `${DOCS_PAGE}#${rule.alert.toLowerCase()}`,
      );
    }
  });

  test("each query parses, and reads only this release's metrics, of instruments OneUptime records", () => {
    for (const rule of rules) {
      const expression: PromQLExpression = parsePromQL(rule.expr);
      const selectors: Array<PromQLVectorSelector> = selectorsOf(expression);

      expect(selectors.length).toBeGreaterThan(0);

      for (const selector of selectors) {
        expect({ rule: rule.alert, metric: selector.name }).toEqual({
          rule: rule.alert,
          metric: expect.any(String),
        });
        expect({
          rule: rule.alert,
          known: knownSeries.has(selector.name as string),
        }).toEqual({ rule: rule.alert, known: true });
        expect(matcherOf(selector, "namespace")).toEqual({
          name: "namespace",
          type: PromQLMatchType.Equal,
          value: NAMESPACE,
        });
        expect(matcherOf(selector, "job")).toEqual({
          name: "job",
          type: PromQLMatchType.RegexMatch,
          value: `${RELEASE}-.+-metrics`,
        });
      }
    }
  });

  test("their words name only labels their query keeps", () => {
    for (const rule of rules) {
      const expression: PromQLExpression = parsePromQL(rule.expr);
      const kept: Array<string> = groupingLabelsOf(expression);
      const named: Array<string> = [
        ...`${rule.annotations.summary} ${rule.annotations.description}`.matchAll(
          /\$labels\.([a-zA-Z_][a-zA-Z0-9_]*)/g,
        ),
      ].map((match: RegExpMatchArray): string => {
        return match[1] as string;
      });

      // Without an aggregation, a series keeps every label it was scraped with.
      if (kept.length === 0) {
        continue;
      }

      for (const label of named) {
        expect({
          rule: rule.alert,
          label: label,
          kept: kept.includes(label),
        }).toEqual({ rule: rule.alert, label: label, kept: true });
      }
    }
  });

  test("they cover what the issue asks for: critical job errors, a growing queue backlog, event-loop lag p99, queries waiting for a database connection and the 5xx rate", () => {
    const reads: (metric: string, label: string, value: string) => boolean = (
      metric: string,
      label: string,
      value: string,
    ): boolean => {
      return rules.some((rule: AlertRule): boolean => {
        return selectorsOf(parsePromQL(rule.expr)).some(
          (selector: PromQLVectorSelector): boolean => {
            return (
              selector.name === metric &&
              matcherOf(selector, label)?.value === value
            );
          },
        );
      });
    };

    expect(
      reads(
        "worker_job_count_total",
        "messaging_destination_name",
        "WorkerCritical",
      ),
    ).toBe(true);
    expect(reads("queue_size", "state", "waiting")).toBe(true);
    expect(
      reads("process_runtime_nodejs_eventloop_lag", "quantile", "p99"),
    ).toBe(true);
    expect(reads("db_client_connection_count", "state", "pending")).toBe(true);
    expect(
      reads("http_server_request_count_total", "status_class", "5xx"),
    ).toBe(true);
  });
});

interface DashboardTarget {
  datasource: { type: string; uid: string };
  expr: string;
  legendFormat: string;
  refId: string;
}

interface DashboardPanel {
  id: number;
  type: string;
  title: string;
  description?: string;
  datasource?: { type: string; uid: string };
  gridPos: { h: number; w: number; x: number; y: number };
  targets?: Array<DashboardTarget>;
}

interface DashboardVariable {
  name: string;
  type: string;
  query: string | { query: string };
  includeAll?: boolean;
  allValue?: string;
}

interface Dashboard {
  title: string;
  uid: string;
  panels: Array<DashboardPanel>;
  templating: { list: Array<DashboardVariable> };
}

const readDashboard: () => Dashboard = (): Dashboard => {
  return JSON.parse(
    fs.readFileSync(
      path.join(CHART_DIRECTORY, "files", "grafana-dashboard.json"),
      "utf8",
    ),
  ) as Dashboard;
};

// What Grafana fills in before the query reaches Prometheus.
const fillGrafanaVariables: (query: string) => string = (
  query: string,
): string => {
  return replaceEvery(
    replaceEvery(
      replaceEvery(query, "$__rate_interval", "5m"),
      "$namespace",
      "NAMESPACE_VARIABLE",
    ),
    "$job",
    "JOB_VARIABLE",
  );
};

describe("the chart's Grafana dashboard of OneUptime's own metrics", () => {
  const dashboard: Dashboard = readDashboard();
  const panels: Array<DashboardPanel> = dashboard.panels.filter(
    (panel: DashboardPanel): boolean => {
      return panel.type !== "row";
    },
  );

  test("is OneUptime's, by a uid that stays", () => {
    expect(dashboard.title).toBe("OneUptime");
    expect(dashboard.uid).toBe("oneuptime-own-metrics");
    expect(panels.length).toBeGreaterThanOrEqual(20);
  });

  test("picks its Prometheus, namespaces and workloads, every one by default", () => {
    const variables: Map<string, DashboardVariable> = new Map(
      dashboard.templating.list.map(
        (variable: DashboardVariable): [string, DashboardVariable] => {
          return [variable.name, variable];
        },
      ),
    );

    expect(variables.get("datasource")).toMatchObject({
      type: "datasource",
      query: "prometheus",
    });

    for (const name of ["namespace", "job"]) {
      const variable: DashboardVariable | undefined = variables.get(name);

      expect(variable).toMatchObject({
        type: "query",
        includeAll: true,
        allValue: ".*",
      });

      const query: string = (variable?.query as { query: string }).query;
      const read: RegExpMatchArray | null = query.match(
        /^label_values\(([a-z_]+)[{(,]/,
      );

      expect(knownSeries.has(read?.[1] as string)).toBe(true);
    }
  });

  test("every panel has an id of its own, reads the chosen Prometheus, and fits the grid without overlapping another", () => {
    const ids: Array<number> = dashboard.panels.map(
      (panel: DashboardPanel): number => {
        return panel.id;
      },
    );

    expect(new Set(ids).size).toBe(ids.length);

    const taken: Set<string> = new Set();

    for (const panel of dashboard.panels) {
      expect(panel.gridPos.x + panel.gridPos.w).toBeLessThanOrEqual(24);

      for (
        let x: number = panel.gridPos.x;
        x < panel.gridPos.x + panel.gridPos.w;
        x++
      ) {
        for (
          let y: number = panel.gridPos.y;
          y < panel.gridPos.y + panel.gridPos.h;
          y++
        ) {
          expect(taken.has(`${x},${y}`)).toBe(false);
          taken.add(`${x},${y}`);
        }
      }
    }

    for (const panel of panels) {
      expect(panel.datasource).toEqual({
        type: "prometheus",
        uid: "${datasource}",
      });
      expect(panel.description?.length).toBeGreaterThan(20);
      expect(panel.targets?.length).toBeGreaterThan(0);
    }
  });

  test("every query parses, and reads the chosen namespaces' and workloads' metrics, of instruments OneUptime records", () => {
    for (const panel of panels) {
      for (const target of panel.targets || []) {
        expect(target.datasource).toEqual({
          type: "prometheus",
          uid: "${datasource}",
        });

        const expression: PromQLExpression = parsePromQL(
          fillGrafanaVariables(target.expr),
        );
        const selectors: Array<PromQLVectorSelector> = selectorsOf(expression);

        expect(selectors.length).toBeGreaterThan(0);

        for (const selector of selectors) {
          expect({
            panel: panel.title,
            metric: selector.name,
            known: knownSeries.has(selector.name as string),
          }).toEqual({
            panel: panel.title,
            metric: selector.name,
            known: true,
          });
          expect(matcherOf(selector, "namespace")).toEqual({
            name: "namespace",
            type: PromQLMatchType.RegexMatch,
            value: "NAMESPACE_VARIABLE",
          });
          expect(matcherOf(selector, "job")).toEqual({
            name: "job",
            type: PromQLMatchType.RegexMatch,
            value: "JOB_VARIABLE",
          });
        }
      }
    }
  });
});
