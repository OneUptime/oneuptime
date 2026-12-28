"use strict";

/**
 * Every pod the chart makes carries appname: oneuptime (#12813), so
 * `kubectl get pods -l appname=oneuptime`, `kubectl logs -l
 * appname=oneuptime` and HelmChart/Public/diagnose.sh find each of them.
 * ClickHouse's and Keeper's pods carried only app.kubernetes.io labels, so
 * the pod listing, kubectl top and the logs left ClickHouse out.
 *
 * These tests render the whole chart, with the default values, with each
 * component a values file can turn on, and with the database operators, and
 * hold every pod template of the chart's own templates to it: a template
 * added later is held too. The pods CloudNativePG and the Altinity operator
 * make get their labels from the Cluster's inheritedMetadata and the
 * installation's pod template. The operators the chart installs as
 * dependencies (charts/) label their own pods: diagnose.sh finds those by
 * app.kubernetes.io/instance. HelmChart/Public/oneuptime/tests/
 * appname-label_test.yaml holds each template's labels.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");

const REPO_ROOT = path.resolve(__dirname, "..", "..");
const CHART = path.join(REPO_ROOT, "HelmChart", "Public", "oneuptime");

const HELM = spawnSync("helm", ["version", "--short"], { encoding: "utf8" });
const HELM_MISSING = Boolean(HELM.error) || HELM.status !== 0;
const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;

// What a values file can turn on, each with pods of its own.
const OPT_INS = {
  worker: { enabled: true },
  // The critical workers (#12914): on from scale: medium up, off by default.
  criticalWorker: { enabled: true },
  telemetryWriter: { enabled: true },
  ingest: { enabled: true },
  pgbouncer: { enabled: true },
  clamav: { enabled: true },
  testServer: { enabled: true },
  home: { enabled: true },
};

const OPERATORS = {
  postgresOperator: { cnpg: { enabled: true } },
  clickhouseOperator: { altinity: { enabled: true } },
};

/*
 * The documents of the chart's own templates, rendered with `values`, each
 * with the template it came from: { source, document }.
 */
const render = (values) => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), "pod-labels-"));
  const file = path.join(dir, "values.json");

  try {
    fs.writeFileSync(file, JSON.stringify(values));

    const result = spawnSync(
      "helm",
      ["template", "ou", CHART, "--namespace", "oneuptime", "--values", file],
      { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
    );

    expect({
      status: result.status,
      error: result.status === 0 ? "" : result.stderr,
    }).toEqual({ status: 0, error: "" });

    return result.stdout
      .split(/^---$/m)
      .map((chunk) => {
        const source = /^# Source: (\S+)$/m.exec(chunk);

        return {
          source: source ? source[1] : "",
          document: yaml.load(chunk),
        };
      })
      .filter((entry) => {
        return (
          entry.document && entry.source.startsWith("oneuptime/templates/")
        );
      });
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
};

/*
 * The pod templates of the rendered documents, as { name, labels }: a
 * workload's, a bare Pod's, the Altinity installation's pod templates and
 * the labels CloudNativePG gives the pods of a Cluster.
 */
const podTemplatesOf = (entries) => {
  const found = [];

  for (const { source, document } of entries) {
    const name = `${document.kind}/${document.metadata.name} (${source})`;
    const spec = document.spec || {};

    if (
      ["Deployment", "StatefulSet", "DaemonSet", "Job"].includes(document.kind)
    ) {
      found.push({ name: name, labels: (spec.template.metadata || {}).labels });
    } else if (document.kind === "CronJob") {
      found.push({
        name: name,
        labels: (spec.jobTemplate.spec.template.metadata || {}).labels,
      });
    } else if (document.kind === "Pod") {
      found.push({ name: name, labels: document.metadata.labels });
    } else if (document.kind === "ClickHouseInstallation") {
      for (const template of (spec.templates || {}).podTemplates || []) {
        found.push({
          name: `${name} pod template ${template.name}`,
          labels: (template.metadata || {}).labels,
        });
      }
    } else if (document.kind === "Cluster") {
      found.push({
        name: `${name} inheritedMetadata`,
        labels: (spec.inheritedMetadata || {}).labels,
      });
    }
  }

  return found;
};

const unlabelled = (templates) => {
  return templates
    .filter((template) => {
      return (template.labels || {}).appname !== "oneuptime";
    })
    .map((template) => {
      return template.name;
    });
};

describeWithHelm(
  "every pod the chart makes carries appname: oneuptime (#12813)",
  () => {
    test("with the default values, ClickHouse's pods too", () => {
      const templates = podTemplatesOf(render({}));

      expect(unlabelled(templates)).toEqual([]);
      expect(
        templates.map((template) => {
          return template.name;
        }),
      ).toContain(
        "StatefulSet/ou-clickhouse-shard0 (oneuptime/templates/clickhouse-statefulset.yaml)",
      );
    });

    test("with every component a values file turns on", () => {
      const templates = podTemplatesOf(render(OPT_INS));

      expect(unlabelled(templates)).toEqual([]);
      expect(templates.length).toBeGreaterThan(14);
      expect(
        templates.map((template) => {
          return template.name;
        }),
      ).toContain(
        "Deployment/ou-critical-worker (oneuptime/templates/critical-worker.yaml)",
      );
    });

    test("on the database operators: Keeper's pods, and those CloudNativePG and the Altinity operator make", () => {
      const templates = podTemplatesOf(render(OPERATORS));
      const names = templates.map((template) => {
        return template.name;
      });

      expect(unlabelled(templates)).toEqual([]);
      expect(names).toEqual(
        expect.arrayContaining([
          "StatefulSet/ou-clickhouse-keeper (oneuptime/templates/clickhouse-keeper.yaml)",
          "ClickHouseInstallation/ou-clickhouse-altinity (oneuptime/templates/clickhouse-altinity-chi.yaml) pod template clickhouse-pod-template",
          "Cluster/ou-postgresql-cnpg (oneuptime/templates/postgresql-cnpg-cluster.yaml) inheritedMetadata",
        ]),
      );
    });
  },
);
