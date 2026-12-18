"use strict";

/**
 * What the oneuptime chart finds wrong with its values as it renders
 * (#12860), rendered by helm itself (helm on PATH; CI has it, see
 * .github/workflows/test.ops.yaml).
 *
 * NOTES.txt prints the chart's warnings once, at the end of helm install and
 * helm upgrade: they scroll away in a CI log, and Argo CD, which renders the
 * chart with helm template, never shows them. The chart renders the same
 * warnings into the ConfigMap <release>-chart-findings
 * (templates/chart-findings.yaml, _chart-findings.tpl), which the app reads
 * for Admin > OneUptime Health and POST /api/admin/health/doctor, and
 * diagnose.sh reads with kubectl. Here:
 *
 *   - for a dozen sets of values, every warning NOTES.txt prints is a finding
 *     in the ConfigMap helm template renders for the same values - the one
 *     Argo CD applies - and the ConfigMap holds no finding NOTES.txt does not
 *     print. NOTES.txt is rendered in a copy of the chart, as a ConfigMap of
 *     its own, since helm template prints no NOTES.txt;
 *   - two renders of the same values give the same ConfigMap, byte for byte,
 *     so a GitOps tool sees no change;
 *   - findings.json holds what the app reads (Common/Types/InstallationHealth/
 *     ChartFindings.ts), and findings.txt the same findings, a line each, in
 *     the four fields diagnose.sh splits.
 *
 * tests/chart-findings_test.yaml holds the findings' words, template by
 * template.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const ONEUPTIME_CHART = path.join(
  REPO_ROOT,
  "HelmChart",
  "Public",
  "oneuptime",
);

const HELM_PROBE = spawnSync("helm", ["version", "--short"], {
  encoding: "utf8",
});
const HELM_MISSING = Boolean(HELM_PROBE.error) || HELM_PROBE.status !== 0;

if (HELM_MISSING && !process.env.CI) {
  // eslint-disable-next-line no-console
  console.warn(
    "Chart findings renders skipped: helm is not on PATH (CI has it, see .github/workflows/test.ops.yaml).",
  );
}

const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;

// Each warning NOTES.txt prints, by the line it starts with, and its finding's id.
const NOTES_WARNINGS = [
  [
    /^ACTION REQUIRED -- incoming email is refused/m,
    "inbound-email-webhook-secret-missing",
  ],
  [
    /^ACTION REQUIRED -- extraEnv overrides no longer reach the cache/m,
    "legacy-cache-extra-env",
  ],
  [
    /^WARNING -- extraEnv names a setting OneUptime does not read/m,
    "unknown-extra-env",
  ],
  [
    /^ACTION RECOMMENDED -- LOG_LEVEL in extraEnv overrides logLevel/m,
    "log-level-in-extra-env",
  ],
  [
    /^ACTION REQUIRED -- \S+-nginx is a second way in/m,
    "gateway-second-way-in",
  ],
  [/^WARNING -- trustedProxyHops is \d+, below/m, "trusted-proxy-hops-too-low"],
  [
    /^Status pages and dashboards on custom domains reach OneUptime through the Ingress only/m,
    "custom-domains-no-ingress-rule",
  ],
  [
    /^Status pages and dashboards on custom domains reach OneUptime through your Gateway only/m,
    "custom-domains-no-gateway-route",
  ],
  [/^WARNING: at full scale-out/m, "capacity-over-budget"],
  [
    /^WARNING: some services autoscale on a resource their pods do not request/m,
    "autoscaler-unmeasurable",
  ],
  [
    /^WARNING: some Node\.js services run without a memory limit/m,
    "node-memory-unlimited",
  ],
  [
    /^WARNING: some services autoscale on a CPU target their pods cannot reach/m,
    "cpu-target-unreachable",
  ],
  [
    /^WARNING: migrate\.runtimeWaitTimeoutSeconds/m,
    "migrate-wait-exceeds-startup-probe",
  ],
  [
    /^ACTION RECOMMENDED -- OneUptime sees visitors at a node's address/m,
    "visitor-addresses-at-node",
  ],
  [
    /^ACTION RECOMMENDED -- nginx\.trustedEdge\.enabled lets everyone in/m,
    "trusted-edge-at-node",
  ],
  [
    /^ACTION RECOMMENDED -- the ClickHouse operator's own user/m,
    "altinity-operator-shipped-password",
  ],
  [
    /^WARNING: OneUptime connects to your PostgreSQL over TLS without checking its certificate, and so does PgBouncer/m,
    "pgbouncer-tls-unverified",
  ],
  [
    /^WARNING: PgBouncer connects to your PostgreSQL with server_tls_sslmode/m,
    "pgbouncer-tls-unverified",
  ],
  [/^IGNORED VALUES: probes\./m, "private-network-probes-ignored"],
  [/^IGNORED VALUES: runner$/m, "runner-values-ignored"],
  [/^DEPRECATED VALUES: /m, "deprecated-cache-values"],
  [/^DEPRECATED VALUE: metalLb\.enabled/m, "deprecated-metallb-enabled"],
  [/^Note: image\.tag is /m, "image-tag-floating"],
  [/^HTTP\/2 is off for /m, "http2-off"],
];

/*
 * Chart findings kept in <release>-chart-findings for OneUptime Health and
 * diagnose.sh, but intentionally omitted from terminal output in NOTES.txt.
 */
const FINDINGS_ONLY = new Set(["generated-secrets-in-manifest"]);

/*
 * The values each case renders with, and a finding it must have, so a case
 * that stops reaching its warning fails rather than compares two empty lists.
 */
const CASES = [
  ["the stock values", {}, "image-tag-floating"],
  [
    "incoming email without a webhook secret",
    {
      host: "oneuptime.example.com",
      inboundEmail: { domain: "in.example.com" },
    },
    "inbound-email-webhook-secret-missing",
  ],
  [
    "a cache setting in extraEnv",
    { extraEnv: [{ name: "REDIS_HOST", value: "cache.example.com" }] },
    "legacy-cache-extra-env",
  ],
  [
    "a name in extraEnv OneUptime does not read (#12879)",
    { extraEnv: [{ name: "PROVISON_SSL", value: "true" }] },
    "unknown-extra-env",
  ],
  [
    "a LOG_LEVEL in a service's extraEnv beside its own logLevel (#13019)",
    {
      worker: {
        enabled: true,
        logLevel: "WARN",
        extraEnv: [{ name: "LOG_LEVEL", value: "DEBUG" }],
      },
    },
    "log-level-in-extra-env",
  ],
  [
    "an ingress controller in front of a gateway that is a LoadBalancer too",
    {
      ingress: { enabled: true, className: "nginx" },
      nginx: { service: { type: "LoadBalancer" } },
      statusPage: { cnameRecord: "status.example.com" },
    },
    "gateway-second-way-in",
  ],
  [
    "an ingress controller with trustedProxyHops below what it needs",
    { ingress: { enabled: true, className: "gce" }, trustedProxyHops: 1 },
    "trusted-proxy-hops-too-low",
  ],
  [
    "custom domains through an Ingress with a rule for one name",
    {
      ingress: { enabled: true, className: "nginx" },
      statusPage: { cnameRecord: "status.example.com" },
    },
    "custom-domains-no-ingress-rule",
  ],
  [
    "custom domains through a Gateway without their route",
    {
      gatewayApi: { enabled: true, parentRefs: [{ name: "eg" }] },
      statusPage: { cnameRecord: "status.example.com" },
    },
    "custom-domains-no-gateway-route",
  ],
  [
    "autoscaling on, past what the databases accept",
    { autoscaling: { enabled: true } },
    "capacity-over-budget",
  ],
  [
    "autoscaling on a resource the pods do not request",
    {
      autoscaling: { enabled: true },
      app: { resources: { requests: {} } },
    },
    "autoscaler-unmeasurable",
  ],
  [
    "a Node.js service without a memory limit",
    { app: { resources: { requests: { cpu: "500m", memory: "1Gi" } } } },
    "node-memory-unlimited",
  ],
  [
    "a CPU target a pod cannot reach",
    {
      keda: { enabled: true },
      app: {
        keda: { enabled: true, targetCPUUtilizationPercentage: 65 },
        resources: { requests: { cpu: 2 } },
      },
    },
    "cpu-target-unreachable",
  ],
  [
    "a migration wait past the startup probe",
    { migrate: { runtimeWaitTimeoutSeconds: 100000 } },
    "migrate-wait-exceeds-startup-probe",
  ],
  /*
   * The notes say nothing of visitors at a node's address while the gateway
   * takes the PROXY protocol (#12980), which names each visitor: the
   * findings said it all the same.
   */
  [
    "a gateway that takes the PROXY protocol",
    {
      nginx: {
        proxyProtocol: { enabled: true, trustedAddresses: ["10.0.0.0/8"] },
      },
    },
    "image-tag-floating",
  ],
  /*
   * host only through a CDN, while the gateway's Service hands it every
   * connection from a node's address: unset, as Kubernetes' default, and
   * Cluster named, which silences the note on visitors at a node's address
   * but not this one.
   */
  [
    "host only through a CDN, behind a Service that names no policy",
    { nginx: { trustedEdge: { enabled: true } } },
    "trusted-edge-at-node",
  ],
  [
    "host only through a CDN, behind a Service whose policy is Cluster",
    {
      nginx: {
        trustedEdge: { enabled: true },
        service: { externalTrafficPolicy: "Cluster" },
      },
    },
    "trusted-edge-at-node",
  ],
  [
    "the ClickHouse operator with the password its chart ships",
    {
      clickhouseOperator: { altinity: { enabled: true } },
      "altinity-clickhouse-operator": {
        secret: { password: "clickhouse_operator_password" },
      },
    },
    "altinity-operator-shipped-password",
  ],
  [
    "PgBouncer in front of a PostgreSQL of yours whose certificate it does not check (#13106)",
    {
      postgresql: { enabled: false },
      externalPostgres: {
        host: "db.example.com",
        password: "secret",
        ssl: { enabled: true, verify: false },
      },
      pgbouncer: { enabled: true },
    },
    "pgbouncer-tls-unverified",
  ],
  [
    "a pgbouncer.serverTls.sslmode that does not verify, though OneUptime checks the certificate",
    {
      postgresql: { enabled: false },
      externalPostgres: {
        host: "db.example.com",
        password: "secret",
        ssl: { enabled: true, verify: true },
      },
      pgbouncer: { enabled: true, serverTls: { sslmode: "prefer" } },
    },
    "pgbouncer-tls-unverified",
  ],
  [
    "billing on, and a chart probe that monitors private networks",
    {
      billing: { enabled: true },
      probes: { one: { allowPrivateNetworkMonitors: true } },
    },
    "private-network-probes-ignored",
  ],
  [
    "runner: and redis: still in the values",
    { runner: { enabled: false }, redis: { auth: { password: "kept" } } },
    "runner-values-ignored",
  ],
  [
    "metalLb.enabled",
    {
      metalLb: {
        enabled: true,
        ipAddressPool: { addresses: ["203.0.113.10/32"] },
      },
    },
    "deprecated-metallb-enabled",
  ],
  [
    "HTTP/2 off on a gateway that provisions certificates",
    {
      host: "oneuptime.example.com",
      ssl: { provision: true },
      nginx: { http2: false },
    },
    "http2-off",
  ],
];

// The NOTES.txt of a render, as a ConfigMap of the chart's copy.
const NOTES_CONFIGMAP = "chart-findings-test-notes";

let chartCopy = null;

/*
 * A copy of the chart that also renders NOTES.txt into a ConfigMap, since
 * helm template prints no NOTES.txt: its text in a named template, included
 * with the root as `.` and `$`, as helm renders NOTES.txt.
 */
const chartWithNotes = () => {
  if (chartCopy) {
    return chartCopy;
  }

  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "chart-findings-"));
  const chart = path.join(dir, "oneuptime");
  fs.cpSync(ONEUPTIME_CHART, chart, {
    recursive: true,
    filter: (source) => {
      return !source.startsWith(path.join(ONEUPTIME_CHART, "tests"));
    },
  });

  const notes = fs.readFileSync(
    path.join(ONEUPTIME_CHART, "templates", "NOTES.txt"),
    "utf8",
  );
  fs.writeFileSync(
    path.join(chart, "templates", "_chart_findings_test_notes.tpl"),
    `{{- define "chartFindingsTest.notes" -}}\n${notes}\n{{- end -}}\n`,
  );
  fs.writeFileSync(
    path.join(chart, "templates", "chart-findings-test-notes.yaml"),
    [
      "apiVersion: v1",
      "kind: ConfigMap",
      "metadata:",
      `  name: ${NOTES_CONFIGMAP}`,
      "data:",
      '  notes: {{ include "chartFindingsTest.notes" . | toJson }}',
      "",
    ].join("\n"),
  );

  chartCopy = { dir: dir, chart: chart };

  return chartCopy;
};

afterAll(() => {
  if (chartCopy) {
    fs.rmSync(chartCopy.dir, { recursive: true, force: true });
  }
});

/*
 * `helm template` of a chart with a values file, as Argo CD renders it:
 * the documents, and the ConfigMaps' text by name.
 */
const render = (chart, values) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "chart-findings-values-"));
  const file = path.join(dir, "values.yaml");

  try {
    fs.writeFileSync(file, JSON.stringify(values));

    const result = spawnSync(
      "helm",
      ["template", "ou", chart, "--namespace", "oneuptime", "--values", file],
      { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
    );

    if (result.status !== 0) {
      throw new Error(`helm template failed: ${result.stderr}`);
    }

    const configMaps = {};
    const texts = {};

    for (const text of result.stdout.split(/^---\s*$/m)) {
      const document = yaml.load(text);

      if (document && document.kind === "ConfigMap") {
        configMaps[document.metadata.name] = document;
        texts[document.metadata.name] = text;
      }
    }

    return { configMaps: configMaps, texts: texts };
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
};

const findingsOf = (rendered) => {
  const configMap = rendered.configMaps["ou-chart-findings"];

  expect(configMap).toBeDefined();

  return JSON.parse(configMap.data["findings.json"]).findings;
};

const idsOfNotes = (notes) => {
  return NOTES_WARNINGS.filter(([pattern]) => {
    return pattern.test(notes);
  }).map(([, id]) => {
    return id;
  });
};

describeWithHelm("the chart's findings", () => {
  test.each(CASES)(
    "are the warnings NOTES.txt prints, for %s",
    (_name, values, expected) => {
      const rendered = render(chartWithNotes().chart, values);
      const notes = rendered.configMaps[NOTES_CONFIGMAP].data.notes;
      const ids = findingsOf(rendered).map((finding) => {
        return finding.id;
      });

      expect(ids).toContain(expected);
      expect(notes).not.toMatch(/^Note for GitOps /m);
      expect(
        ids
          .filter((id) => {
            return !FINDINGS_ONLY.has(id);
          })
          .sort(),
      ).toEqual([...idsOfNotes(notes)].sort());
    },
    120000,
  );

  test("are the same ConfigMap on every render of the same values", () => {
    for (const values of [CASES[0][1], CASES[1][1], CASES[3][1]]) {
      const first = render(ONEUPTIME_CHART, values);
      const second = render(ONEUPTIME_CHART, values);

      expect(first.texts["ou-chart-findings"]).toBeDefined();
      expect(second.texts["ou-chart-findings"]).toBe(
        first.texts["ou-chart-findings"],
      );
    }
  }, 240000);

  test("hold what the app reads, and findings.txt the same findings in four fields", () => {
    const rendered = render(ONEUPTIME_CHART, {
      host: "oneuptime.example.com",
      inboundEmail: { domain: "in.example.com" },
      extraEnv: [{ name: "REDIS_HOST", value: "cache.example.com" }],
      ingress: { enabled: true, className: "nginx" },
      nginx: { service: { type: "LoadBalancer" } },
      autoscaling: { enabled: true },
    });
    const configMap = rendered.configMaps["ou-chart-findings"];
    const json = JSON.parse(configMap.data["findings.json"]);

    expect(json.version).toBe(1);
    expect(json.findings.length).toBeGreaterThan(3);

    for (const finding of json.findings) {
      // What parseChartFindings keeps: an id, a severity, words and a fix.
      expect(finding.id).toMatch(/^[a-z0-9][a-z0-9-]{0,99}$/);
      expect(["fix", "warn"]).toContain(finding.severity);
      expect(typeof finding.words).toBe("string");
      expect(finding.words.trim().length).toBeGreaterThan(0);
      expect(finding.words.length).toBeLessThanOrEqual(2000);
      expect(typeof finding.fix).toBe("string");
      expect(finding.fix.length).toBeLessThanOrEqual(2000);
      expect(typeof finding.setting).toBe("string");
    }

    expect(
      json.findings.find((finding) => {
        return finding.id === "inbound-email-webhook-secret-missing";
      }),
    ).toMatchObject({
      severity: "fix",
      setting: "inboundEmail.webhookSecret",
      covers: "inbound-email-secret-missing",
    });

    const lines = configMap.data["findings.txt"].split("\n");

    expect(lines.length).toBe(json.findings.length);
    lines.forEach((line, index) => {
      const fields = line.split("|");
      const finding = json.findings[index];

      expect(fields.length).toBe(4);
      expect(fields[0]).toBe(finding.severity);
      expect(fields[1]).toBe(finding.id);
      expect(fields[2]).toBe(finding.words.replace(/[|\r\n]+/g, " ").trim());
      expect(fields[3]).toBe(finding.fix.replace(/[|\r\n]+/g, " ").trim());
    });
  }, 120000);
});
