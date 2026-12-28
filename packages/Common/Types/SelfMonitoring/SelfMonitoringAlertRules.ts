/*
 * THE ALERTS TO START FROM, AS THE PROJECT THAT WATCHES ONEUPTIME HAS THEM
 * (#12833).
 *
 * The Helm chart's PrometheusRule (HelmChart/Public/oneuptime/files/
 * prometheus-rules.yaml) and the docs (self-hosted/monitor-oneuptime, Alerts
 * to start from) name seven alerts on OneUptime's own metrics. Turning on
 * Monitor This OneUptime makes a Metrics monitor of each in the project
 * that watches it, read as the docs say a OneUptime project reads them: the
 * same expression, with the selector left out, and its comparison moved to
 * the monitor's condition. The rule file is read the way Monitors > Import
 * reads any Prometheus rule file (ObservabilityImport/Prometheus/
 * PrometheusRules), so its `for` is every value of the monitor's window,
 * its severity picks the project's severity, and its summary and
 * description are what the incident or alert says.
 *
 * This is that file, as the server reads it: the chart's files are not
 * shipped in OneUptime's image. Tests/Types/SelfMonitoring/
 * SelfMonitoringAlertRules holds it to the chart's file, rule by rule, and
 * to the docs, so the three never disagree.
 *
 * OneUptimeMetricsDown is the one rule left out: it reads `up`, which only
 * a Prometheus records for each scrape, so a OneUptime project has no such
 * series. The heartbeat (SELF_HEARTBEAT_URL) is how it hears that OneUptime
 * stopped.
 */

// What a rule says, as the chart's file writes it.
export interface SelfMonitoringAlertRule {
  alert: string;
  expr: string;
  for: string;
  labels: { severity: string };
  annotations: {
    summary: string;
    description: string;
    runbook_url: string;
  };
}

// The chart's rule that a OneUptime project has no series for.
export const SELF_MONITORING_RULES_LEFT_OUT: ReadonlyArray<string> = [
  "OneUptimeMetricsDown",
];

export const SELF_MONITORING_ALERT_RULES: ReadonlyArray<SelfMonitoringAlertRule> =
  [
    {
      alert: "OneUptimeCriticalJobFailing",
      expr: `sum by (namespace, messaging_operation_name) (
  increase(worker_job_count_total{messaging_destination_name="WorkerCritical", outcome=~"failure|timeout"}[15m])
) >= 3`,
      for: "5m",
      labels: { severity: "critical" },
      annotations: {
        summary: "A job that on-call paging depends on keeps failing.",
        description:
          "{{ $labels.messaging_operation_name }}, on the WorkerCritical queue that runs on-call paging, escalations, heartbeat, online-status and SLA checks, failed or timed out 3 times or more in 15 minutes (now {{ $value | humanize }}). Pages and incidents it handles may not go out. Its errors are in the worker's logs, or in the critical workers' logs where they take the queue.",
        runbook_url:
          "https://oneuptime.com/docs/self-hosted/monitor-oneuptime#oneuptimecriticaljobfailing",
      },
    },
    {
      alert: "OneUptimeCronFailing",
      expr: `sum by (namespace, job, cron_job) (
  increase(oneuptime_cron_run_count_total{outcome="error"}[15m])
) >= 3`,
      for: "5m",
      labels: { severity: "warning" },
      annotations: {
        summary: "A scheduled job keeps failing.",
        description:
          "{{ $labels.cron_job }}, in {{ $labels.job }}, failed 3 times or more in 15 minutes (now {{ $value | humanize }}). In a probe, these jobs fetch the monitors it checks and report that it is alive. Its errors are in that workload's logs.",
        runbook_url:
          "https://oneuptime.com/docs/self-hosted/monitor-oneuptime#oneuptimecronfailing",
      },
    },
    {
      alert: "OneUptimeQueueBacklogGrowing",
      expr: `max by (namespace, messaging_destination_name) (
  queue_size{state="waiting"}
) > 1000
and
(
  max by (namespace, messaging_destination_name) (
    queue_size{state="waiting"}
  )
  -
  max by (namespace, messaging_destination_name) (
    queue_size{state="waiting"} offset 30m
  )
) > 0`,
      for: "15m",
      labels: { severity: "warning" },
      annotations: {
        summary: "A queue's backlog keeps growing.",
        description:
          "The {{ $labels.messaging_destination_name }} queue holds more than 1000 waiting jobs (now {{ $value | humanize }}), and more than 30 minutes ago: the workers take them more slowly than they come. Add worker replicas, or look for a slow job in the worker's traces.",
        runbook_url:
          "https://oneuptime.com/docs/self-hosted/monitor-oneuptime#oneuptimequeuebackloggrowing",
      },
    },
    {
      alert: "OneUptimeEventLoopLagHigh",
      expr: `max by (namespace, job, pod) (
  process_runtime_nodejs_eventloop_lag{quantile="p99"}
) > 500`,
      for: "10m",
      labels: { severity: "warning" },
      annotations: {
        summary: "A OneUptime process is too busy to answer in time.",
        description:
          "The event loop of {{ $labels.pod }} is more than 500 ms late at p99 (now {{ $value | humanize }}): every request, job and timer in that process waits as long. A CPU limit that throttles the pod, or one long synchronous task, does this.",
        runbook_url:
          "https://oneuptime.com/docs/self-hosted/monitor-oneuptime#oneuptimeeventlooplaghigh",
      },
    },
    {
      alert: "OneUptimeDatabaseConnectionsWaiting",
      expr: `max by (namespace, job, pod, db_pool_role) (
  db_client_connection_count{state="pending"}
) > 0`,
      for: "10m",
      labels: { severity: "warning" },
      annotations: {
        summary: "Queries wait for a database connection.",
        description:
          "Queries in {{ $labels.pod }} wait for a Postgres connection ({{ $labels.db_pool_role }} pool), and have for 10 minutes (now {{ $value | humanize }}): its pool is full. Look for slow queries, or raise the pool's size within what Postgres allows.",
        runbook_url:
          "https://oneuptime.com/docs/self-hosted/monitor-oneuptime#oneuptimedatabaseconnectionswaiting",
      },
    },
    {
      alert: "OneUptimeServerErrors",
      expr: `(
  sum by (namespace, job) (
    rate(http_server_request_count_total{status_class="5xx"}[5m])
  )
  /
  sum by (namespace, job) (
    rate(http_server_request_count_total[5m])
  )
) > 0.05
and
sum by (namespace, job) (
  rate(http_server_request_count_total[5m])
) > 0.1`,
      for: "10m",
      labels: { severity: "warning" },
      annotations: {
        summary: "OneUptime answers many requests with a server error.",
        description:
          "More than 5% of the requests {{ $labels.job }} answered in the last 5 minutes were 5xx errors (now {{ $value | humanizePercentage }}). Their causes are in its logs and traces.",
        runbook_url:
          "https://oneuptime.com/docs/self-hosted/monitor-oneuptime#oneuptimeservererrors",
      },
    },
  ];

/*
 * A rule's expression, as a OneUptime project reads it. `pod` is a label that
 * Prometheus gives what it scrapes. OneUptime's own telemetry names the pod
 * it comes from in an attribute, or its host where it runs in no pod, so
 * `pod` is made of the one there is.
 */
export const readInOneUptimeProject: (expr: string) => string = (
  expr: string,
): string => {
  return expr.replace(
    /(by \([^()]*\bpod\b[^()]*\) \(\s*)([^()]*[^()\s])/g,
    '$1label_join($2, "pod", "", "resource_k8s_pod_name", "resource_host_name")',
  );
};

/*
 * The rules as one rule file: the document Monitors > Import reads
 * (convertPrometheusRules), with the chart's group name.
 */
export const getSelfMonitoringAlertRulesDocument: () => Record<
  string,
  unknown
> = (): Record<string, unknown> => {
  return {
    groups: [
      {
        name: "oneuptime",
        rules: SELF_MONITORING_ALERT_RULES.map(
          (rule: SelfMonitoringAlertRule): Record<string, unknown> => {
            return {
              alert: rule.alert,
              expr: readInOneUptimeProject(rule.expr),
              for: rule.for,
              labels: { ...rule.labels },
              annotations: { ...rule.annotations },
            };
          },
        ),
      },
    ],
  };
};
