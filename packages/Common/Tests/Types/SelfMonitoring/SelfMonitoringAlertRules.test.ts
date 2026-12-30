import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";
import { parseYaml } from "../../Helpers/Yaml";
import {
  getSelfMonitoringAlertRulesDocument,
  readInOneUptimeProject,
  SELF_MONITORING_ALERT_RULES,
  SELF_MONITORING_RULES_LEFT_OUT,
  SelfMonitoringAlertRule,
} from "../../../Types/SelfMonitoring/SelfMonitoringAlertRules";
import { convertPrometheusRules } from "../../../Utils/ObservabilityImport/Prometheus/PrometheusRules";
import {
  AlertImportItem,
  AlertImportPlan,
  ImportItemStatus,
  ImportedAlertRule,
  ImportedAlertSeverity,
} from "../../../Types/ObservabilityImport/ObservabilityImport";
import {
  EvaluateOverTimeType,
  FilterType,
  NoDataPolicy,
} from "../../../Types/Monitor/CriteriaFilter";
import RollingTime from "../../../Types/RollingTime/RollingTime";
import { findPromQLMonitorExpressionProblem } from "../../../Utils/PromQL/PromQLMonitorExpression";

/*
 * The monitors the project that watches OneUptime is made with (#12833) are
 * the Helm chart's alert rules, as the docs say a OneUptime project reads
 * them: the same expression with the selector left out. The server cannot
 * read the chart's file (it is not in OneUptime's image), so it keeps a copy
 * (SelfMonitoringAlertRules). This holds the copy to the chart's file and to
 * the docs page, so that the chart, the page and the monitors never say
 * different things.
 */

const REPOSITORY: string = path.resolve(__dirname, "../../../../..");

const CHART_RULES_FILE: string = path.join(
  REPOSITORY,
  "HelmChart",
  "Public",
  "oneuptime",
  "files",
  "prometheus-rules.yaml",
);

const DOCS_PAGE_FILE: string = path.join(
  REPOSITORY,
  "packages",
  "App",
  "FeatureSet",
  "Docs",
  "Content",
  "en",
  "self-hosted",
  "monitor-oneuptime.md",
);

const SELECTOR: string = "ONEUPTIME_METRICS_SELECTOR";

// An expression with the chart's selector left out, as the docs say to.
const withoutSelector: (expr: string) => string = (expr: string): string => {
  return expr.split(`{${SELECTOR}}`).join("").split(`${SELECTOR}, `).join("");
};

const sameSpacing: (text: string) => string = (text: string): string => {
  return text.replace(/\s+/g, " ").trim();
};

const readChartRules: () => Array<SelfMonitoringAlertRule> =
  (): Array<SelfMonitoringAlertRule> => {
    const file: {
      groups: Array<{ name: string; rules: Array<SelfMonitoringAlertRule> }>;
    } = parseYaml(fs.readFileSync(CHART_RULES_FILE, "utf8")) as {
      groups: Array<{ name: string; rules: Array<SelfMonitoringAlertRule> }>;
    };

    expect(file.groups).toHaveLength(1);

    return file.groups[0]!.rules;
  };

const ourRule: (alert: string) => SelfMonitoringAlertRule | undefined = (
  alert: string,
): SelfMonitoringAlertRule | undefined => {
  return SELF_MONITORING_ALERT_RULES.find(
    (rule: SelfMonitoringAlertRule): boolean => {
      return rule.alert === alert;
    },
  );
};

describe("the alerts the project that watches OneUptime starts with", () => {
  const chartRules: Array<SelfMonitoringAlertRule> = readChartRules();

  test("are the chart's rules, but for the ones a OneUptime project has no series for", () => {
    const chartNames: Array<string> = chartRules.map(
      (rule: SelfMonitoringAlertRule): string => {
        return rule.alert;
      },
    );

    expect(
      SELF_MONITORING_ALERT_RULES.map(
        (rule: SelfMonitoringAlertRule): string => {
          return rule.alert;
        },
      ),
    ).toEqual(
      chartNames.filter((name: string): boolean => {
        return !SELF_MONITORING_RULES_LEFT_OUT.includes(name);
      }),
    );

    // Each one left out is still the chart's, so the docs say why it is not here.
    for (const name of SELF_MONITORING_RULES_LEFT_OUT) {
      expect(chartNames).toContain(name);
    }
  });

  test("each says what the chart's rule says, with the selector left out", () => {
    for (const chartRule of chartRules) {
      if (SELF_MONITORING_RULES_LEFT_OUT.includes(chartRule.alert)) {
        continue;
      }

      const rule: SelfMonitoringAlertRule | undefined = ourRule(
        chartRule.alert,
      );

      expect(rule).toBeDefined();
      expect({
        alert: chartRule.alert,
        expr: sameSpacing(withoutSelector(chartRule.expr)),
      }).toEqual({ alert: chartRule.alert, expr: sameSpacing(rule!.expr) });
      expect(rule!.expr).not.toContain(SELECTOR);
      expect(rule!.for).toBe(chartRule.for);
      expect(rule!.labels).toEqual(chartRule.labels);
      expect(rule!.annotations).toEqual(chartRule.annotations);
    }
  });

  test("each becomes a Metrics monitor's PromQL step the way Monitors > Import reads the chart's file", () => {
    const plan: AlertImportPlan = convertPrometheusRules([
      getSelfMonitoringAlertRulesDocument(),
    ]);

    expect(plan.items).toHaveLength(SELF_MONITORING_ALERT_RULES.length);

    for (const item of plan.items) {
      expect({ name: item.name, status: item.status }).toEqual({
        name: item.name,
        status: expect.not.stringMatching(ImportItemStatus.NotConverted),
      });

      const rule: ImportedAlertRule = item.rule as ImportedAlertRule;

      expect(rule).toBeDefined();
      expect(findPromQLMonitorExpressionProblem(rule.promQL)).toBeNull();
      // Prometheus' `for`: every value of the window must breach.
      expect(rule.aggregation).toBe(EvaluateOverTimeType.AllValues);
      // No series is no breach: a quiet OneUptime is a well one.
      expect(rule.onNoData).toBe(NoDataPolicy.Ignore);
      expect(rule.description).toContain(
        "https://oneuptime.com/docs/self-hosted/monitor-oneuptime#",
      );
    }

    const byName: Map<string, ImportedAlertRule> = new Map<
      string,
      ImportedAlertRule
    >(
      plan.items.map((item: AlertImportItem): [string, ImportedAlertRule] => {
        return [item.name, item.rule as ImportedAlertRule];
      }),
    );

    // A comparison at the end moves to the monitor's condition.
    expect(byName.get("OneUptimeCriticalJobFailing")).toMatchObject({
      filterType: FilterType.GreaterThanOrEqualTo,
      threshold: 3,
      rollingTime: RollingTime.Past5Minutes,
      severity: ImportedAlertSeverity.Critical,
    });
    expect(byName.get("OneUptimeEventLoopLagHigh")).toMatchObject({
      filterType: FilterType.GreaterThan,
      threshold: 500,
      rollingTime: RollingTime.Past10Minutes,
      severity: ImportedAlertSeverity.Warning,
    });
    expect(byName.get("OneUptimeEventLoopLagHigh")?.promQL).not.toContain(
      "> 500",
    );

    /*
     * Two conditions joined by `and` stay in the expression, which then
     * returns a series only while both hold: any series is a breach.
     */
    expect(byName.get("OneUptimeQueueBacklogGrowing")).toMatchObject({
      filterType: FilterType.GreaterThan,
      threshold: 0,
      rollingTime: RollingTime.Past15Minutes,
    });
    expect(byName.get("OneUptimeQueueBacklogGrowing")?.promQL).toContain(
      "> 1000",
    );
  });

  test("each alert reads well without the firing value, which a OneUptime project leaves out", () => {
    const said: Array<string> = convertPrometheusRules([
      getSelfMonitoringAlertRulesDocument(),
    ]).items.map((item: AlertImportItem): string => {
      return (item.rule as ImportedAlertRule).description;
    });

    expect(said).toEqual([
      "{{messaging_operation_name}}, on the WorkerCritical queue that runs on-call paging, escalations, heartbeat, online-status and SLA checks, failed or timed out 3 times or more in 15 minutes. Pages and incidents it handles may not go out. Its errors are in the worker's logs, or in the critical workers' logs where they take the queue.\n\nRunbook: https://oneuptime.com/docs/self-hosted/monitor-oneuptime#oneuptimecriticaljobfailing",
      "{{cron_job}}, in {{job}}, failed 3 times or more in 15 minutes. In a probe, these jobs fetch the monitors it checks and report that it is alive. Its errors are in that workload's logs.\n\nRunbook: https://oneuptime.com/docs/self-hosted/monitor-oneuptime#oneuptimecronfailing",
      "The {{messaging_destination_name}} queue holds more than 1000 waiting jobs, and more than 30 minutes ago: the workers take them more slowly than they come. Add worker replicas, or look for a slow job in the worker's traces.\n\nRunbook: https://oneuptime.com/docs/self-hosted/monitor-oneuptime#oneuptimequeuebackloggrowing",
      "The event loop of {{pod}} is more than 500 ms late at p99: every request, job and timer in that process waits as long. A CPU limit that throttles the pod, or one long synchronous task, does this.\n\nRunbook: https://oneuptime.com/docs/self-hosted/monitor-oneuptime#oneuptimeeventlooplaghigh",
      "Queries in {{pod}} wait for a Postgres connection ({{db_pool_role}} pool), and have for 10 minutes: its pool is full. Look for slow queries, or raise the pool's size within what Postgres allows.\n\nRunbook: https://oneuptime.com/docs/self-hosted/monitor-oneuptime#oneuptimedatabaseconnectionswaiting",
      "More than 5% of the requests {{job}} answered in the last 5 minutes were 5xx errors. Their causes are in its logs and traces.\n\nRunbook: https://oneuptime.com/docs/self-hosted/monitor-oneuptime#oneuptimeservererrors",
    ]);
  });

  test("a OneUptime project reads the pod of a rule from what OneUptime's own telemetry says of it", () => {
    for (const rule of SELF_MONITORING_ALERT_RULES) {
      const read: string = readInOneUptimeProject(rule.expr);

      if (!rule.expr.includes("pod")) {
        expect(read).toBe(rule.expr);
        continue;
      }

      expect(sameSpacing(read)).toMatch(
        /^max by \(.*pod.*\) \( label_join\([a-z_]+\{.*\}, "pod", "", "resource_k8s_pod_name", "resource_host_name"\) \) > \d+$/,
      );
      expect(
        read
          .replace("label_join(", "")
          .replace(
            ', "pod", "", "resource_k8s_pod_name", "resource_host_name")',
            "",
          ),
      ).toBe(rule.expr);
      expect(findPromQLMonitorExpressionProblem(read)).toBeNull();
    }
  });

  test("the docs page has a section on each, and says which one a OneUptime project does without", () => {
    const page: string = fs.readFileSync(DOCS_PAGE_FILE, "utf8");

    for (const rule of SELF_MONITORING_ALERT_RULES) {
      expect(page).toContain(`### ${rule.alert}\n`);
    }

    for (const name of SELF_MONITORING_RULES_LEFT_OUT) {
      expect(page).toContain(`### ${name}\n`);
      expect(page).toContain("a OneUptime project has no such series");
    }
  });
});
