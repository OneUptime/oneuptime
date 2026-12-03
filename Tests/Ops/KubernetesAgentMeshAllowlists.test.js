"use strict";

/**
 * The kubernetes-agent chart's service mesh scrapes keep only their metric
 * allowlists (#12468), and those keep every sidecar metric the cluster's
 * Service Mesh page charts.
 *
 * Every meshed pod's sidecar is scraped, and a sidecar serves hundreds of
 * series: every Envoy statistic, and a series per latency bound for each pair
 * of workloads it talks between. So envoy-stats keeps only
 * serviceMesh.istio.metricsAllowlist, and linkerd-proxy only
 * serviceMesh.linkerd.metricsAllowlist (templates/configmap-deployment.yaml;
 * tests/mesh-csi-allowlists_test.yaml holds the rendered keep rules). A chart
 * on the page that reads a metric its mesh's allowlist leaves out would stay
 * empty, so each allowlist is held here to the metrics the page's sidecar
 * charts read: Istio's traffic and Envoy's upstream charts, and Linkerd's
 * traffic charts. The page's other charts read what no sidecar serves:
 * istiod, Linkerd's control plane and Cilium, none of them scraped by the
 * agent.
 *
 * Each allowlist entry is a regular expression for a whole metric name, as
 * the keep rule joins them: ^(entry|entry|...)$. The CSI allowlist is held to
 * keeping the CSI metrics and dropping the Go runtime's.
 */

const fs = require("fs");
const path = require("path");
const yaml = require("js-yaml");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const VALUES = yaml.load(
  fs.readFileSync(
    path.join(REPO_ROOT, "HelmChart/Public/kubernetes-agent/values.yaml"),
    "utf8",
  ),
);
const SERVICE_MESH_PAGE = fs.readFileSync(
  path.join(
    REPO_ROOT,
    "packages/App/FeatureSet/Dashboard/src/Pages/Kubernetes/View/ServiceMesh.tsx",
  ),
  "utf8",
);

// What the keep rule keeps: a name the joined entries match whole.
function keeps(allowlist, metricName) {
  return new RegExp(`^(${allowlist.join("|")})$`).test(metricName);
}

// The metrics a function of the Service Mesh page charts.
function metricsChartedBy(functionName) {
  const start = SERVICE_MESH_PAGE.indexOf(`\nfunction ${functionName}(`);
  expect(start).toBeGreaterThan(-1);
  const end = SERVICE_MESH_PAGE.indexOf("\nfunction ", start + 1);
  const body = SERVICE_MESH_PAGE.slice(start, end === -1 ? undefined : end);

  return [...body.matchAll(/metricName: "([^"]+)"/g)].map((match) => {
    return match[1];
  });
}

describe("the service mesh scrapes' metric allowlists", () => {
  test.each([
    ["istio", ["getIstioTrafficQueries", "getEnvoyQueries"]],
    ["linkerd", ["getLinkerdTrafficQueries"]],
  ])(
    "%s's keeps every sidecar metric the Service Mesh page charts",
    (mesh, functions) => {
      const allowlist = VALUES.serviceMesh[mesh].metricsAllowlist;
      const charted = functions.flatMap(metricsChartedBy);

      // Harness guard: the charts were found.
      expect(charted.length).toBeGreaterThanOrEqual(5);
      expect(
        charted.filter((metricName) => {
          return !keeps(allowlist, metricName);
        }),
      ).toEqual([]);
    },
  );

  test("keep the request latency's buckets, for percentiles, and drop what no chart reads", () => {
    const istio = VALUES.serviceMesh.istio.metricsAllowlist;
    const linkerd = VALUES.serviceMesh.linkerd.metricsAllowlist;

    expect(keeps(istio, "istio_request_duration_milliseconds_bucket")).toBe(
      true,
    );
    expect(keeps(linkerd, "response_latency_ms_bucket")).toBe(true);

    for (const dropped of [
      "istio_request_bytes_bucket",
      "envoy_server_memory_allocated",
      "envoy_cluster_manager_cds_update_success",
      "istio_agent_go_goroutines",
    ]) {
      expect([dropped, keeps(istio, dropped)]).toEqual([dropped, false]);
    }
    for (const dropped of [
      "process_cpu_seconds_total",
      "control_request_total",
    ]) {
      expect([dropped, keeps(linkerd, dropped)]).toEqual([dropped, false]);
    }
  });

  test("each mesh is scraped every 30 seconds by default", () => {
    expect(VALUES.serviceMesh.istio.scrapeInterval).toBe("30s");
    expect(VALUES.serviceMesh.linkerd.scrapeInterval).toBe("30s");
  });
});

describe("the CSI scrape's metric allowlist", () => {
  test("keeps the CSI metrics, and drops the Go runtime's and the process's", () => {
    const allowlist = VALUES.csi.metricsAllowlist;

    for (const kept of [
      "csi_sidecar_operations_seconds_bucket",
      "csi_sidecar_operations_seconds_count",
      "aws_ebs_csi_read_ops_total",
    ]) {
      expect([kept, keeps(allowlist, kept)]).toEqual([kept, true]);
    }
    for (const dropped of [
      "go_goroutines",
      "go_memstats_alloc_bytes",
      "process_cpu_seconds_total",
      "promhttp_metric_handler_requests_total",
    ]) {
      expect([dropped, keeps(allowlist, dropped)]).toEqual([dropped, false]);
    }
  });
});
