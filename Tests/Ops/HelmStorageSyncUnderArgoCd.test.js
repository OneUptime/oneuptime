"use strict";

/**
 * The storage-sync hook of gitops: argocd (#12861), run as its pod runs it.
 *
 * Argo CD renders the chart with `helm template`, where `lookup` returns
 * nothing, so what #12628 made safe under helm went wrong there. Raising a
 * database's persistence size, or changing its storage class, rendered a new
 * volume template into a StatefulSet that exists, which Kubernetes refuses
 * ("updates to statefulset spec ... are forbidden"): the sync failed and the
 * disk did not grow. And the database-layout guard never ran, so turning on
 * an operator pointed OneUptime at an empty database. With gitops: argocd a
 * pre-install / pre-upgrade hook (templates/storage-sync-job.yaml), which
 * Argo CD runs as a PreSync hook, does it in the cluster: it fails with the
 * guard's own words, grows the claims, and deletes a StatefulSet whose data
 * volume template changes with --cascade=orphan, so the sync makes it again.
 *
 * These render the chart (helm on PATH; CI has it) with the values of the
 * last sync, whose StatefulSets and claims stand for the live ones, then run
 * the hook of the new values with bash against a stand-in kubectl that keeps
 * them in a file. It answers only the calls the script is meant to make, and
 * deletes a StatefulSet only with --cascade=orphan, so a script that deletes
 * a pod or a claim, or deletes without orphaning, fails here first.
 * HelmChart/Public/oneuptime/tests/storage-sync_test.yaml holds the rest of
 * what the chart renders.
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

const RELEASE = "ou";
const NAMESPACE = "oneuptime";
const ARGOCD = { gitops: "argocd" };

// What the script asks kubectl for, exactly.
const STATEFULSET_EXPRESSION =
  'jsonpath={.metadata.name}{"|"}{range .spec.volumeClaimTemplates[?(@.metadata.name=="data")]}{.spec.resources.requests.storage}{"|"}{.spec.storageClassName}{"|"}{.metadata.labels}{"|"}{.spec.accessModes}{"|"}{.spec}{end}';
const CLAIM_EXPRESSION = "jsonpath={.spec.resources.requests.storage}";

/*
 * The layout guard's words, as templates/database-layout-guard.yaml says them
 * where lookup reads the cluster (tests/database-layout-guard_test.yaml).
 */
const OVERRIDE =
  "Once the data is moved, or to start with an empty database on purpose, set allowDatabaseLayoutChange: true for that one upgrade.";
const CNPG_ON = `postgresOperator.cnpg.enabled is true, but this install's Postgres data is in the built-in StatefulSet ${RELEASE}-postgresql, and no CloudNativePG cluster holds it yet. This upgrade would start an empty database and point OneUptime at it. To move the data, set postgresOperator.cnpg.migrateFrom: standalone as well: HelmChart/Docs/MigratePostgresStandaloneToOperator.md. ${OVERRIDE}`;
/*
 * The hook runs with postgresOperator.cnpg.enabled left out (and highAvailability
 * off), so the guard names it as not set (#12890's oneuptime.databaseLayoutGuard.off).
 */
const CNPG_OFF = `postgresOperator.cnpg.enabled is not set and highAvailability is off, but this install's Postgres data is in the CloudNativePG cluster ${RELEASE}-postgresql-cnpg. This upgrade would point OneUptime at the built-in Postgres StatefulSet instead, which does not have it. Set postgresOperator.cnpg.enabled: true again, or copy the data to the built-in Postgres first. ${OVERRIDE}`;
const ALTINITY_ON = `clickhouseOperator.altinity.enabled is true, but this install's telemetry is in the built-in ClickHouse StatefulSet ${RELEASE}-clickhouse-shard0, and no ClickHouseInstallation holds it yet. This upgrade would start an empty ClickHouse and point OneUptime at it: logs, traces and metrics would be gone from view. To switch with the telemetry kept, set clickhouseOperator.altinity.migrateFrom: standalone as well: HelmChart/Docs/MigrateClickhouseStandaloneToOperator.md. ${OVERRIDE}`;

const HELM_PROBE = spawnSync("helm", ["version", "--short"], {
  encoding: "utf8",
});
const HELM_MISSING = Boolean(HELM_PROBE.error) || HELM_PROBE.status !== 0;

if (HELM_MISSING && !process.env.CI) {
  // eslint-disable-next-line no-console
  console.warn(
    "The storage-sync hook of gitops: argocd is not checked: helm is not on PATH (CI has it, see .github/workflows/test.ops.yaml).",
  );
}

const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;

/*
 * The stand-in kubectl: a Node script that reads and changes the file
 * FAKE_CLUSTER names, { statefulSets: { <name>: { volume } }, claims:
 * { <name>: { storage, expandable } }, served: [API group], cnpgClusters:
 * { <name>: {} }, installations: { <name>: {} }, forbidden: ["<resource>/<name>"],
 * calls: [...], orphaned: [StatefulSet] }. A StatefulSet's volume is its data
 * volume template as the API server keeps it, or null.
 */
const FAKE_KUBECTL = `
const fs = require("fs");
const file = process.env.FAKE_CLUSTER;
const cluster = JSON.parse(fs.readFileSync(file, "utf8"));
const args = process.argv.slice(2);
const GROUPS = {
  "postgresql.cnpg.io": ["backups.postgresql.cnpg.io", "clusters.postgresql.cnpg.io", "poolers.postgresql.cnpg.io", "scheduledbackups.postgresql.cnpg.io"],
  "clickhouse.altinity.com": ["clickhouseinstallations.clickhouse.altinity.com", "clickhouseinstallationtemplates.clickhouse.altinity.com", "clickhouseoperatorconfigurations.clickhouse.altinity.com"],
};
const KINDS = {
  statefulset: { objects: "statefulSets", name: "statefulset.apps" },
  persistentvolumeclaim: { objects: "claims", name: "persistentvolumeclaim" },
  "clusters.postgresql.cnpg.io": { group: "postgresql.cnpg.io", objects: "cnpgClusters", name: "cluster.postgresql.cnpg.io" },
  "clickhouseinstallations.clickhouse.altinity.com": { group: "clickhouse.altinity.com", objects: "installations", name: "clickhouseinstallation.clickhouse.altinity.com" },
};

function save() {
  fs.writeFileSync(file, JSON.stringify(cluster, null, 2));
}
function refuse(message, code = 1) {
  process.stderr.write(message + "\\n");
  save();
  process.exit(code);
}
function unexpected() {
  refuse("unexpected kubectl call: " + args.join(" "), 3);
}
function flag(name) {
  const at = args.indexOf(name);
  return at === -1 ? undefined : args[at + 1];
}
// A map or a list as kubectl's jsonpath prints it: Go's JSON, keys sorted.
function goJson(value) {
  if (Array.isArray(value)) {
    return "[" + value.map(goJson).join(",") + "]";
  }
  if (value !== null && typeof value === "object") {
    return "{" + Object.keys(value).sort().map((key) => JSON.stringify(key) + ":" + goJson(value[key])).join(",") + "}";
  }
  return JSON.stringify(value);
}

cluster.calls.push(args.join(" "));

if (args[0] === "api-resources") {
  const group = args.filter((arg) => arg.startsWith("--api-group=")).map((arg) => arg.slice(12))[0];
  if (!GROUPS[group] || flag("--output") !== "name") {
    unexpected();
  }
  if (cluster.served.includes(group)) {
    process.stdout.write(GROUPS[group].join("\\n") + "\\n");
  }
  save();
  process.exit(0);
}

if (flag("--namespace") !== ${JSON.stringify(NAMESPACE)}) {
  unexpected();
}

if (args[0] === "get" && KINDS[args[1]] && args.includes("--ignore-not-found")) {
  const kind = KINDS[args[1]];
  if (kind.group && !cluster.served.includes(kind.group)) {
    refuse('error: the server doesn\\'t have a resource type "' + args[1].split(".")[0] + '"');
  }
  if (cluster.forbidden.includes(args[1] + "/" + args[2])) {
    refuse("Error from server (Forbidden): " + args[1] + ' "' + args[2] + '" is forbidden');
  }
  const object = cluster[kind.objects][args[2]];
  const output = flag("--output");
  if (output === "name") {
    if (object !== undefined) {
      process.stdout.write(kind.name + "/" + args[2] + "\\n");
    }
  } else if (args[1] === "statefulset" && output === ${JSON.stringify(STATEFULSET_EXPRESSION)}) {
    if (object !== undefined) {
      let text = args[2] + "|";
      if (object.volume) {
        const spec = object.volume.spec;
        const labels = object.volume.metadata.labels;
        text += [
          spec.resources.requests.storage,
          spec.storageClassName === undefined ? "" : spec.storageClassName,
          labels ? goJson(labels) : "",
          spec.accessModes ? goJson(spec.accessModes) : "",
          goJson(spec),
        ].join("|");
      }
      process.stdout.write(text);
    }
  } else if (args[1] === "persistentvolumeclaim" && output === ${JSON.stringify(CLAIM_EXPRESSION)}) {
    if (object !== undefined) {
      process.stdout.write(object.storage);
    }
  } else {
    unexpected();
  }
  save();
  process.exit(0);
}

if (args[0] === "patch" && args[1] === "persistentvolumeclaim" && flag("--type") === "merge") {
  const claim = cluster.claims[args[2]];
  if (!claim) {
    refuse('Error from server (NotFound): persistentvolumeclaims "' + args[2] + '" not found');
  }
  if (!claim.expandable) {
    refuse('Error from server (Forbidden): persistentvolumeclaims "' + args[2] + '" is forbidden: only dynamically provisioned pvc can be resized and the storageclass that provisions the pvc must support resize');
  }
  claim.storage = JSON.parse(flag("-p")).spec.resources.requests.storage;
  process.stdout.write("persistentvolumeclaim/" + args[2] + " patched\\n");
  save();
  process.exit(0);
}

if (args[0] === "delete" && args[1] === "statefulset" && args.length === 7 && args.includes("--cascade=orphan") && args.includes("--wait=false")) {
  if (!(args[2] in cluster.statefulSets)) {
    refuse('Error from server (NotFound): statefulsets.apps "' + args[2] + '" not found');
  }
  delete cluster.statefulSets[args[2]];
  cluster.orphaned.push(args[2]);
  process.stdout.write('statefulset.apps "' + args[2] + '" deleted\\n');
  save();
  process.exit(0);
}

unexpected();
`;

let workDir;

beforeAll(() => {
  workDir = fs.mkdtempSync(path.join(os.tmpdir(), "storage-sync-"));
  fs.mkdirSync(path.join(workDir, "bin"));
  fs.writeFileSync(
    path.join(workDir, "bin", "kubectl"),
    `#!${process.execPath}\n${FAKE_KUBECTL}`,
    { mode: 0o755 },
  );
});

afterAll(() => {
  fs.rmSync(workDir, { recursive: true, force: true });
});

const renders = new Map();

// The chart rendered with these values, as `helm template` (and Argo CD) does.
function render(values) {
  const key = JSON.stringify(values);

  if (!renders.has(key)) {
    const file = path.join(workDir, "values.json");
    fs.writeFileSync(file, key);

    const result = spawnSync(
      "helm",
      [
        "template",
        RELEASE,
        ONEUPTIME_CHART,
        "--namespace",
        NAMESPACE,
        "--values",
        file,
      ],
      { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
    );

    // Helm's stderr only on a failure: it also warns there, of a kubeconfig's mode.
    expect({
      status: result.status,
      error: result.status === 0 ? "" : result.stderr,
    }).toEqual({ status: 0, error: "" });

    renders.set(key, yaml.loadAll(result.stdout).filter(Boolean));
  }

  return JSON.parse(JSON.stringify(renders.get(key)));
}

/*
 * A cluster as the last sync, with these values, left it: the StatefulSets
 * it applied, as the API server keeps them (volumeMode defaulted), and a
 * claim of its template's size for each data volume.
 */
function clusterAfter(
  values,
  {
    expandable = true,
    served = [],
    cnpgClusters = [],
    installations = [],
  } = {},
) {
  const cluster = {
    statefulSets: {},
    claims: {},
    served,
    cnpgClusters: {},
    installations: {},
    forbidden: [],
    calls: [],
    orphaned: [],
  };

  for (const document of render(values)) {
    if (document.kind !== "StatefulSet") {
      continue;
    }
    const volume =
      (document.spec.volumeClaimTemplates || []).find((template) => {
        return template.metadata.name === "data";
      }) || null;

    if (volume) {
      volume.spec.volumeMode = "Filesystem";
      cluster.claims[`data-${document.metadata.name}-0`] = {
        storage: volume.spec.resources.requests.storage,
        expandable,
      };
    }
    cluster.statefulSets[document.metadata.name] = { volume };
  }
  for (const name of cnpgClusters) {
    cluster.cnpgClusters[name] = {};
  }
  for (const name of installations) {
    cluster.installations[name] = {};
  }

  return cluster;
}

// Runs the hook these values render against the cluster.
function runHook(values, cluster) {
  const job = render(values).find((document) => {
    return (
      document.kind === "Job" &&
      document.metadata.name === `${RELEASE}-storage-sync`
    );
  });

  expect({ job: Boolean(job) }).toEqual({ job: true });

  const file = path.join(workDir, "cluster.json");
  fs.writeFileSync(file, JSON.stringify(cluster));

  const result = spawnSync(
    "bash",
    ["--norc", "-c", job.spec.template.spec.containers[0].command[2]],
    {
      encoding: "utf8",
      env: {
        PATH: `${path.join(workDir, "bin")}:${process.env.PATH}`,
        FAKE_CLUSTER: file,
      },
      timeout: 60000,
    },
  );
  const after = JSON.parse(fs.readFileSync(file, "utf8"));

  return {
    status: result.status,
    stdout: result.stdout,
    stderr: result.stderr,
    calls: after.calls,
    claims: after.claims,
    orphaned: after.orphaned,
    statefulSets: Object.keys(after.statefulSets),
  };
}

// The calls that change something: patches and deletes.
function changes(run) {
  return run.calls.filter((call) => {
    return /^(patch|delete) /.test(call);
  });
}

describeWithHelm("the storage-sync hook of gitops: argocd (#12861)", () => {
  // --- growing a disk -----------------------------------------------------------
  test("raising clickhouse.persistence.size from 25Gi to 50Gi grows the claim, then lets the sync give the StatefulSet its new template", () => {
    const run = runHook(
      { ...ARGOCD, clickhouse: { persistence: { size: "50Gi" } } },
      clusterAfter(ARGOCD),
    );

    expect({ status: run.status, stderr: run.stderr }).toEqual({
      status: 0,
      stderr: "",
    });
    expect(run.claims).toEqual({
      [`data-${RELEASE}-postgresql-0`]: { storage: "25Gi", expandable: true },
      [`data-${RELEASE}-clickhouse-shard0-0`]: {
        storage: "50Gi",
        expandable: true,
      },
    });
    // The claim grows before anything is deleted, and only the StatefulSet
    // whose template changes goes, orphaning its pod and claim.
    expect(changes(run)).toEqual([
      `patch persistentvolumeclaim data-${RELEASE}-clickhouse-shard0-0 --namespace ${NAMESPACE} --type merge -p {"spec":{"resources":{"requests":{"storage":"50Gi"}}}}`,
      `delete statefulset ${RELEASE}-clickhouse-shard0 --namespace ${NAMESPACE} --cascade=orphan --wait=false`,
    ]);
    expect(run.stdout).toContain(
      `Asked for data-${RELEASE}-clickhouse-shard0-0 to grow from 25Gi to 50Gi.`,
    );
    expect(run.stdout).toContain(
      `${RELEASE}-clickhouse-shard0's data volume template changes (size 25Gi to 50Gi), which Kubernetes does not allow on a StatefulSet that exists.`,
    );
    expect(run.stdout).toContain(
      `${RELEASE}-postgresql's data volume template does not change.`,
    );
  });

  test("the next sync, with the claim grown and the StatefulSet made again, changes nothing", () => {
    const values = { ...ARGOCD, clickhouse: { persistence: { size: "50Gi" } } };
    const run = runHook(values, clusterAfter(values));

    expect({ status: run.status, stderr: run.stderr }).toEqual({
      status: 0,
      stderr: "",
    });
    expect(changes(run)).toEqual([]);
    expect(run.stdout).toContain(
      `data-${RELEASE}-clickhouse-shard0-0 has 50Gi: nothing to grow.`,
    );
  });

  test("a claim whose storage class cannot grow stops the sync before any StatefulSet is deleted, and says what to do", () => {
    const run = runHook(
      { ...ARGOCD, clickhouse: { persistence: { size: "50Gi" } } },
      clusterAfter(ARGOCD, { expandable: false }),
    );

    expect(run.status).toBe(1);
    expect(run.stderr).toContain(
      `Could not grow data-${RELEASE}-clickhouse-shard0-0 to 50Gi: see the error above. A claim grows only when its storage class allows volume expansion`,
    );
    expect(run.stderr).toContain(
      "The sync stops here, before it applies anything. Set clickhouse.persistence.size back to 25Gi to sync without growing it, or copy the data to a bigger volume (HelmChart/Docs/Clickhouse.md).",
    );
    expect(run.stderr).not.toContain("Postgres.md");
    expect(run.orphaned).toEqual([]);
    expect(run.claims[`data-${RELEASE}-clickhouse-shard0-0`].storage).toBe(
      "25Gi",
    );
  });

  /*
   * Each volume names its own doc when its claim cannot grow: the log named
   * Postgres.md and Clickhouse.md for every claim, vLLM's model cache too.
   */
  test("a vLLM cache claim that cannot grow names vLLM's doc, not a database's", () => {
    const vllm = { ...ARGOCD, vllm: { enabled: true } };
    const run = runHook(
      { ...ARGOCD, vllm: { enabled: true, persistence: { size: "100Gi" } } },
      clusterAfter(vllm, { expandable: false }),
    );

    expect(run.status).toBe(1);
    expect(run.stderr).toContain(
      `Could not grow data-${RELEASE}-vllm-0 to 100Gi: see the error above.`,
    );
    expect(run.stderr).toContain(
      "Set vllm.persistence.size back to 50Gi to sync without growing it, or move the model cache to a bigger volume, where the model downloads again (HelmChart/Docs/Vllm.md).",
    );
    expect(run.stderr).not.toMatch(/Postgres\.md|Clickhouse\.md/);
    expect(run.orphaned).toEqual([]);
  });

  test("a scale profile's size alone grows no claim, and says which setting does", () => {
    const run = runHook({ ...ARGOCD, scale: "small" }, clusterAfter(ARGOCD));

    expect({ status: run.status, stderr: run.stderr }).toEqual({
      status: 0,
      stderr: "",
    });
    expect(
      changes(run).filter((call) => {
        return call.startsWith("patch ");
      }),
    ).toEqual([]);
    expect(run.stdout).toContain(
      `data-${RELEASE}-clickhouse-shard0-0 has 25Gi, and the scale profile gives new volumes 50Gi. A profile's size alone grows no volume that exists: set clickhouse.persistence.size to grow it.`,
    );
  });

  test("a size below the claim's leaves the claim as it is", () => {
    const run = runHook(
      { ...ARGOCD, clickhouse: { persistence: { size: "40Gi" } } },
      clusterAfter({
        ...ARGOCD,
        clickhouse: { persistence: { size: "50Gi" } },
      }),
    );

    expect({ status: run.status, stderr: run.stderr }).toEqual({
      status: 0,
      stderr: "",
    });
    expect(run.stdout).toContain(
      `clickhouse.persistence.size is 40Gi, below the 50Gi data-${RELEASE}-clickhouse-shard0-0 has. A volume cannot shrink, so it stays 50Gi.`,
    );
    expect(run.claims[`data-${RELEASE}-clickhouse-shard0-0`].storage).toBe(
      "50Gi",
    );
  });

  test("reads 1.5Gi in the values and the API server's 1536Mi as one size", () => {
    const values = {
      ...ARGOCD,
      postgresql: { primary: { persistence: { size: "1.5Gi" } } },
    };
    const cluster = clusterAfter(values);
    const live = cluster.statefulSets[`${RELEASE}-postgresql`].volume;

    expect(live.spec.resources.requests.storage).toBe("1.5Gi");
    live.spec.resources.requests.storage = "1536Mi";
    cluster.claims[`data-${RELEASE}-postgresql-0`].storage = "1536Mi";

    const run = runHook(values, cluster);

    expect({ status: run.status, stderr: run.stderr }).toEqual({
      status: 0,
      stderr: "",
    });
    expect(changes(run)).toEqual([]);
  });

  // --- the storage class --------------------------------------------------------
  test("a new global.storageClass makes the StatefulSets again with it, and leaves their claims as they are", () => {
    const run = runHook(
      { ...ARGOCD, global: { storageClass: "fast" } },
      clusterAfter(ARGOCD),
    );

    expect({ status: run.status, stderr: run.stderr }).toEqual({
      status: 0,
      stderr: "",
    });
    expect(changes(run)).toEqual([
      `delete statefulset ${RELEASE}-postgresql --namespace ${NAMESPACE} --cascade=orphan --wait=false`,
      `delete statefulset ${RELEASE}-clickhouse-shard0 --namespace ${NAMESPACE} --cascade=orphan --wait=false`,
    ]);
    expect(run.stdout).toContain(
      `${RELEASE}-postgresql's data volume template changes (storage class none set to fast)`,
    );
    // Valkey keeps no data on a volume by default: nothing changes there.
    expect(run.statefulSets).toContain(`${RELEASE}-valkey`);
  });

  test("keeps a StatefulSet whose template already names the storage class, and tells the empty class from none", () => {
    const values = {
      ...ARGOCD,
      global: { storageClass: "fast" },
      postgresql: { primary: { persistence: { storageClass: "-" } } },
    };
    const kept = runHook(values, clusterAfter(values));

    expect({ status: kept.status, stderr: kept.stderr }).toEqual({
      status: 0,
      stderr: "",
    });
    expect(changes(kept)).toEqual([]);

    const changed = runHook(values, clusterAfter(ARGOCD));

    expect(changed.stdout).toContain(
      `${RELEASE}-postgresql's data volume template changes (storage class none set to "")`,
    );
  });

  // --- a data volume turned on ---------------------------------------------------
  test("turning Valkey's persistence on makes its StatefulSet again with a data volume", () => {
    const run = runHook(
      { ...ARGOCD, valkey: { master: { persistence: { enabled: true } } } },
      clusterAfter(ARGOCD),
    );

    expect({ status: run.status, stderr: run.stderr }).toEqual({
      status: 0,
      stderr: "",
    });
    expect(changes(run)).toEqual([
      `delete statefulset ${RELEASE}-valkey --namespace ${NAMESPACE} --cascade=orphan --wait=false`,
    ]);
    expect(run.stdout).toContain(
      `data-${RELEASE}-valkey-0 does not exist yet: the StatefulSet creates it with 8Gi.`,
    );
    expect(run.stdout).toContain(
      `${RELEASE}-valkey's data volume template changes (a data volume of 8Gi added)`,
    );
  });

  // --- nothing to do -------------------------------------------------------------
  test("changes nothing on an install whose StatefulSets already have the templates of the values", () => {
    const run = runHook(ARGOCD, clusterAfter(ARGOCD));

    expect({ status: run.status, stderr: run.stderr }).toEqual({
      status: 0,
      stderr: "",
    });
    expect(changes(run)).toEqual([]);
    expect(run.stdout).toContain("The databases are where the data is.");
  });

  test("changes nothing on a new install: the sync makes the StatefulSets", () => {
    const cluster = clusterAfter(ARGOCD);
    cluster.statefulSets = {};
    cluster.claims = {};

    const run = runHook(
      { ...ARGOCD, clickhouse: { persistence: { size: "50Gi" } } },
      cluster,
    );

    expect({ status: run.status, stderr: run.stderr }).toEqual({
      status: 0,
      stderr: "",
    });
    expect(changes(run)).toEqual([]);
    expect(run.stdout).toContain(
      `${RELEASE}-clickhouse-shard0 does not exist yet: the sync creates it.`,
    );
  });

  test("stops before it deletes anything when it cannot read a StatefulSet", () => {
    const cluster = clusterAfter(ARGOCD);
    cluster.forbidden.push(`statefulset/${RELEASE}-valkey`);

    const run = runHook(
      { ...ARGOCD, global: { storageClass: "fast" } },
      cluster,
    );

    expect(run.status).toBe(1);
    expect(run.stderr).toContain(
      `Could not read the StatefulSet ${RELEASE}-valkey (see the error above). Nothing more was changed.`,
    );
    expect(changes(run)).toEqual([]);
  });

  // --- the database layout -------------------------------------------------------
  test("turning on CloudNativePG while the data is in the built-in StatefulSet fails the sync with the layout guard's words, before anything changes", () => {
    for (const served of [[], ["postgresql.cnpg.io"]]) {
      const run = runHook(
        {
          ...ARGOCD,
          postgresOperator: { cnpg: { enabled: true } },
          clickhouse: { persistence: { size: "50Gi" } },
        },
        clusterAfter(ARGOCD, { served }),
      );

      expect({ served, status: run.status, stderr: run.stderr }).toEqual({
        served,
        status: 1,
        stderr: `${CNPG_ON}\n`,
      });
      expect(changes(run)).toEqual([]);
    }
  });

  test("lets the runbook's cutover through: the CloudNativePG cluster it imported into holds the data", () => {
    const run = runHook(
      { ...ARGOCD, postgresOperator: { cnpg: { enabled: true } } },
      clusterAfter(ARGOCD, {
        served: ["postgresql.cnpg.io"],
        cnpgClusters: [`${RELEASE}-postgresql-cnpg`],
      }),
    );

    expect({ status: run.status, stderr: run.stderr }).toEqual({
      status: 0,
      stderr: "",
    });
    // The built-in StatefulSet is no longer the chart's to change.
    expect(run.statefulSets).toContain(`${RELEASE}-postgresql`);
    expect(changes(run)).toEqual([]);
  });

  test("turning CloudNativePG off while the data is in its cluster fails the sync", () => {
    const operator = {
      ...ARGOCD,
      postgresOperator: { cnpg: { enabled: true } },
    };
    const run = runHook(
      ARGOCD,
      clusterAfter(operator, {
        served: ["postgresql.cnpg.io"],
        cnpgClusters: [`${RELEASE}-postgresql-cnpg`],
      }),
    );

    expect({ status: run.status, stderr: run.stderr }).toEqual({
      status: 1,
      stderr: `${CNPG_OFF}\n`,
    });
    expect(changes(run)).toEqual([]);
  });

  test("turning on the Altinity operator while the telemetry is in the built-in StatefulSet fails the sync", () => {
    const run = runHook(
      { ...ARGOCD, clickhouseOperator: { altinity: { enabled: true } } },
      clusterAfter(ARGOCD),
    );

    expect({ status: run.status, stderr: run.stderr }).toEqual({
      status: 1,
      stderr: `${ALTINITY_ON}\n`,
    });
    expect(changes(run)).toEqual([]);
  });

  test("allowDatabaseLayoutChange lets the switch through without reading an operator's resources", () => {
    const run = runHook(
      {
        ...ARGOCD,
        allowDatabaseLayoutChange: true,
        postgresOperator: { cnpg: { enabled: true } },
      },
      clusterAfter(ARGOCD),
    );

    expect({ status: run.status, stderr: run.stderr }).toEqual({
      status: 0,
      stderr: "",
    });
    expect(
      run.calls.filter((call) => {
        return /api-resources|cnpg|altinity/.test(call);
      }),
    ).toEqual([]);
  });
});
