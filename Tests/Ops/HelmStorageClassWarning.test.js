"use strict";

/**
 * What `helm install` prints when the chart's data volumes wait for a
 * default StorageClass the cluster does not have (#12866): the warning
 * oneuptime.storageClass.warning writes, in
 * HelmChart/Public/oneuptime/charts/oneuptime-partials/templates/
 * _storage-class.tpl (the chart's partials, a library subchart, #13471), for
 * the cluster's classes, none of them the default.
 *
 * NOTES.txt reads the classes with lookup, and helm-unittest's stand-in
 * cluster cannot list a kind it holds none of, so the chart's own suite
 * (tests/storage-class-check_test.yaml) cannot reach a cluster with no
 * StorageClass at all: kubeadm's, bare metal's, MicroK8s' without its storage
 * add-on. These render the warning with real helm (on PATH; CI has it), from
 * a chart that holds the template file alone and gives it the classes and
 * volumes, as the check gives them after reading the cluster.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");

const TEMPLATE = path.resolve(
  __dirname,
  "..",
  "..",
  "HelmChart",
  "Public",
  "oneuptime",
  "charts",
  "oneuptime-partials",
  "templates",
  "_storage-class.tpl",
);

const HELM_PROBE = spawnSync("helm", ["version", "--short"], {
  encoding: "utf8",
});
const HELM_MISSING = Boolean(HELM_PROBE.error) || HELM_PROBE.status !== 0;

if (HELM_MISSING && !process.env.CI) {
  // eslint-disable-next-line no-console
  console.warn(
    "The StorageClass warning is not rendered: helm is not on PATH (CI has it, see .github/workflows/test.ops.yaml).",
  );
}

const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;

let chartDir;

beforeAll(() => {
  chartDir = fs.mkdtempSync(path.join(os.tmpdir(), "storage-class-warning-"));
  fs.mkdirSync(path.join(chartDir, "templates"));
  fs.writeFileSync(
    path.join(chartDir, "Chart.yaml"),
    "apiVersion: v2\nname: storage-class-warning\nversion: 0.1.0\n",
  );
  fs.copyFileSync(
    TEMPLATE,
    path.join(chartDir, "templates", "_storage-class.tpl"),
  );
  fs.writeFileSync(
    path.join(chartDir, "templates", "warning.yaml"),
    [
      "apiVersion: v1",
      "kind: ConfigMap",
      "metadata:",
      "  name: warning",
      "data:",
      '  text: {{ include "oneuptime.storageClass.warning" (dict "Release" .Release "Classes" .Values.classes "Volumes" .Values.volumes) | quote }}',
      "",
    ].join("\n"),
  );
});

afterAll(() => {
  fs.rmSync(chartDir, { recursive: true, force: true });
});

// The warning for these classes (none the default) and waiting volumes.
const warning = (classes, volumes) => {
  const values = path.join(chartDir, "values.json");

  fs.writeFileSync(values, JSON.stringify({ classes, volumes }));

  const result = spawnSync(
    "helm",
    [
      "template",
      "ou",
      chartDir,
      "--namespace",
      "oneuptime",
      "--values",
      values,
    ],
    { encoding: "utf8" },
  );

  expect({ status: result.status, stderr: result.stderr }).toEqual({
    status: 0,
    stderr: "",
  });

  return yaml.load(result.stdout).data.text;
};

describeWithHelm("helm install's StorageClass warning", () => {
  test("on a cluster with no StorageClass at all, says nothing makes the volumes, and what to install", () => {
    expect(warning([], ["postgresql", "clickhouse"])).toBe(
      "\n\nWARNING: this cluster has no StorageClass, so nothing makes the volumes of postgresql and clickhouse: their claims stay Pending, and so do the databases and every pod that waits for them. Install a storage provisioner that makes a default StorageClass (your platform's CSI driver; on a single node, local-path-provisioner), and Kubernetes gives it to the claims that wait. Or make a PersistentVolume with no class for each claim yourself.",
    );
  });

  test("on a cluster whose one class is not the default, names it in the commands that make it the default or name it", () => {
    expect(warning(["standard"], ["postgresql", "clickhouse"])).toBe(
      [
        "",
        "",
        "WARNING: none of this cluster's StorageClasses (standard) is its default, and no class is named for the volumes of postgresql and clickhouse, so their claims wait for a default one: they stay Pending, and so do the databases and every pod that waits for them.",
        "",
        "Make standard the default, and Kubernetes gives it to the claims that wait:",
        "",
        `  kubectl patch storageclass standard -p '{"metadata":{"annotations":{"storageclass.kubernetes.io/is-default-class":"true"}}}'`,
        "",
        "Or name the class in this release's values, and leave the cluster without a default. A claim keeps the class it was made with, so uninstall, delete the claims that are Pending, and install again with it:",
        "",
        "  helm uninstall ou --namespace oneuptime",
        "  kubectl get pvc --namespace oneuptime",
        "  kubectl delete pvc --namespace oneuptime <each claim that is Pending>",
        "  helm install ou oneuptime/oneuptime --namespace oneuptime -f values.yaml --set global.storageClass=standard",
      ].join("\n"),
    );
  });

  test("with several classes, lists them, and leaves the one to pick to the reader", () => {
    const text = warning(["fast", "slow"], ["clickhouse"]);

    expect(text).toContain(
      "none of this cluster's StorageClasses (fast, slow) is its default, and no class is named for the volumes of clickhouse, so",
    );
    expect(text).toContain("Make one of them the default");
    expect(text).toContain("kubectl patch storageclass <name> -p ");
    expect(text).toContain("--set global.storageClass=<name>");
  });

  test("names every volume that waits, the last after an and", () => {
    expect(
      warning(
        [],
        ["postgresql-cnpg", "clickhouse-altinity", "clickhouse-keeper"],
      ),
    ).toContain(
      "nothing makes the volumes of postgresql-cnpg, clickhouse-altinity and clickhouse-keeper:",
    );
  });

  test("says nothing when no volume waits", () => {
    expect(warning([], [])).toBe("");
    expect(warning(["standard"], [])).toBe("");
  });
});
