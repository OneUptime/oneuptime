"use strict";

/**
 * The hook Job that makes the chart's keys and database passwords in the
 * cluster (#12853), run as its pod runs it.
 *
 * Argo CD renders the chart with `helm template`, which cannot read the
 * cluster: a key the chart generated into the manifest was a new random one on
 * every render, and each sync applied it, with a new encryption key, database
 * passwords the databases refuse and new probes. With `gitops: argocd` (or
 * `secrets.generateInCluster`) the manifest holds no key, and a pre-install /
 * pre-upgrade hook Job (templates/secrets-generate-job.yaml), which Argo CD
 * runs as a PreSync hook, writes them in the cluster: a value set in the values
 * first, then the value the Secret holds, which it never changes, then an older
 * Secret's, then a new random one.
 *
 * These render the chart (helm on PATH; CI has it), and run the Job's script
 * with bash against a stand-in kubectl that keeps Secrets in a file the way the
 * API server does (stringData folded into data, a basic-auth Secret refused
 * without its keys, a merge patch). It answers only the calls the script is
 * meant to make, so a script that changes what it asks fails here first.
 * HelmChart/Public/oneuptime/tests/secrets-generate-in-cluster_test.yaml holds
 * the rest of what the chart renders, and
 * HelmChart/Tests/suites/secrets-lifecycle.sh runs the hook on a cluster.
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

const RELEASE = "oneuptime";
const NAMESPACE = "oneuptime";
const SEED = `${RELEASE}-secrets-seed`;

// What the script asks kubectl for each Secret it reads, exactly.
const READ_EXPRESSION =
  'jsonpath={.metadata.name}{"\\t"}{.metadata.annotations.argocd\\.argoproj\\.io/sync-options}{"\\t"}{.metadata.annotations.argocd\\.argoproj\\.io/compare-options}{"\\t"}{.data}';

const HELM_PROBE = spawnSync("helm", ["version", "--short"], {
  encoding: "utf8",
});
const HELM_MISSING = Boolean(HELM_PROBE.error) || HELM_PROBE.status !== 0;

if (HELM_MISSING && !process.env.CI) {
  // eslint-disable-next-line no-console
  console.warn(
    "The hook that makes the chart's keys in the cluster is not checked: helm is not on PATH (CI has it, see .github/workflows/test.ops.yaml).",
  );
}

const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;

/*
 * The stand-in kubectl: a Node script that reads and writes the Secrets of
 * the file FAKE_CLUSTER names, { secrets: { "<namespace>/<name>": Secret },
 * calls: [...], forbidden: ["<namespace>/<name>", ...] }.
 */
const FAKE_KUBECTL = `
const fs = require("fs");
const file = process.env.FAKE_CLUSTER;
const cluster = JSON.parse(fs.readFileSync(file, "utf8"));
const args = process.argv.slice(2);

function save() {
  fs.writeFileSync(file, JSON.stringify(cluster, null, 2));
}
function refuse(message, code = 1) {
  process.stderr.write(message + "\\n");
  save();
  process.exit(code);
}
function flag(name) {
  const at = args.indexOf(name);
  return at === -1 ? undefined : args[at + 1];
}
function base64(text) {
  return Buffer.from(text, "utf8").toString("base64");
}
function foldStringData(secret) {
  for (const [key, value] of Object.entries(secret.stringData || {})) {
    secret.data = secret.data || {};
    secret.data[key] = base64(value);
  }
  delete secret.stringData;
  for (const [key, value] of Object.entries(secret.data || {})) {
    if (!/^[A-Za-z0-9+/]*={0,2}$/.test(value) || base64(Buffer.from(value, "base64").toString("utf8")) !== value) {
      refuse('Secret "' + secret.metadata.name + '" is invalid: data[' + key + ']: not base64');
    }
  }
  if (secret.type === "kubernetes.io/basic-auth" && !("username" in (secret.data || {})) && !("password" in (secret.data || {}))) {
    refuse('Secret "' + secret.metadata.name + '" is invalid: data[username]: Required value');
  }
}
function mergePatch(target, patch) {
  for (const [key, value] of Object.entries(patch)) {
    if (value === null) {
      delete target[key];
    } else if (typeof value === "object" && !Array.isArray(value)) {
      target[key] = mergePatch(typeof target[key] === "object" && target[key] !== null ? target[key] : {}, value);
    } else {
      target[key] = value;
    }
  }
  return target;
}

const verb = args[0];
cluster.calls.push(args.join(" "));

if (verb === "get" && args[1] === "secret") {
  const id = flag("--namespace") + "/" + args[2];
  if (!args.includes("--ignore-not-found") || flag("--output") !== ${JSON.stringify(READ_EXPRESSION)}) {
    refuse("unexpected kubectl call: " + args.join(" "), 3);
  }
  if ((cluster.forbidden || []).includes(id)) {
    refuse('Error from server (Forbidden): secrets "' + args[2] + '" is forbidden');
  }
  const secret = cluster.secrets[id];
  if (secret) {
    const annotations = secret.metadata.annotations || {};
    const data = secret.data && Object.keys(secret.data).length > 0
      ? JSON.stringify(Object.fromEntries(Object.keys(secret.data).sort().map((key) => [key, secret.data[key]])))
      : "";
    process.stdout.write([secret.metadata.name, annotations["argocd.argoproj.io/sync-options"] || "", annotations["argocd.argoproj.io/compare-options"] || "", data].join("\\t"));
  }
  save();
  process.exit(0);
}

if (verb === "create" && flag("--filename") === "-") {
  const secret = JSON.parse(fs.readFileSync(0, "utf8"));
  if (secret.apiVersion !== "v1" || secret.kind !== "Secret") {
    refuse("unexpected kubectl call: create " + JSON.stringify(secret), 3);
  }
  const id = secret.metadata.namespace + "/" + secret.metadata.name;
  if ((cluster.forbidden || []).includes(id)) {
    refuse('Error from server (Forbidden): secrets is forbidden');
  }
  if (cluster.secrets[id]) {
    refuse('Error from server (AlreadyExists): secrets "' + secret.metadata.name + '" already exists');
  }
  foldStringData(secret);
  cluster.secrets[id] = secret;
  save();
  process.exit(0);
}

if (verb === "patch" && args[1] === "secret" && flag("--type") === "merge") {
  const id = flag("--namespace") + "/" + args[2];
  if ((cluster.forbidden || []).includes(id)) {
    refuse('Error from server (Forbidden): secrets "' + args[2] + '" is forbidden');
  }
  const secret = cluster.secrets[id];
  if (!secret) {
    refuse('Error from server (NotFound): secrets "' + args[2] + '" not found');
  }
  // Read from standard input: a value on the command line can be read by others.
  if (flag("--patch-file") !== "/dev/stdin") {
    refuse("unexpected kubectl call: " + args.join(" "), 3);
  }
  mergePatch(secret, JSON.parse(fs.readFileSync(0, "utf8")));
  foldStringData(secret);
  save();
  process.exit(0);
}

refuse("unexpected kubectl call: " + args.join(" "), 3);
`;

let workDir;

beforeAll(() => {
  workDir = fs.mkdtempSync(path.join(os.tmpdir(), "secrets-generate-"));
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

// The chart rendered with these values, as `helm template` prints it.
function renderText(values) {
  const file = path.join(workDir, "values.json");
  fs.writeFileSync(file, JSON.stringify(values));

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

  return result.stdout;
}

function render(values) {
  return yaml.loadAll(renderText(values)).filter(Boolean);
}

function base64(text) {
  return Buffer.from(text, "utf8").toString("base64");
}

function decoded(secret) {
  return Object.fromEntries(
    Object.entries(secret.data || {}).map(([key, value]) => {
      return [key, Buffer.from(value, "base64").toString("utf8")];
    }),
  );
}

// A Secret as the API server keeps it: its stringData folded into data.
function stored(name, values, metadata = {}) {
  return {
    apiVersion: "v1",
    kind: "Secret",
    metadata: { name, namespace: NAMESPACE, ...metadata },
    type: "Opaque",
    data: Object.fromEntries(
      Object.entries(values).map(([key, value]) => {
        return [key, base64(value)];
      }),
    ),
  };
}

/*
 * The hook of a render: the Job's script, and the seed Secret, which Helm or
 * Argo CD creates before the Job.
 */
function hookOf(values) {
  const documents = render(values);
  const job = documents.find((document) => {
    return (
      document.kind === "Job" &&
      document.metadata.name === `${RELEASE}-secrets-generate`
    );
  });
  const seed = documents.find((document) => {
    return document.kind === "Secret" && document.metadata.name === SEED;
  });

  expect({ job: Boolean(job), seed: Boolean(seed) }).toEqual({
    job: true,
    seed: true,
  });

  return {
    script: job.spec.template.spec.containers[0].command[2],
    seed: stored(SEED, seed.stringData || {}),
  };
}

/*
 * Runs the script against a cluster that holds `secrets` and the seed, and
 * returns what it printed and the Secrets it left.
 */
function runHook(hook, secrets = [], forbidden = []) {
  const file = path.join(workDir, "cluster.json");
  const cluster = { secrets: {}, calls: [], forbidden };

  for (const secret of [hook.seed, ...secrets]) {
    cluster.secrets[`${secret.metadata.namespace}/${secret.metadata.name}`] =
      JSON.parse(JSON.stringify(secret));
  }
  fs.writeFileSync(file, JSON.stringify(cluster));

  const result = spawnSync("bash", ["--norc", "-c", hook.script], {
    encoding: "utf8",
    env: {
      PATH: `${path.join(workDir, "bin")}:${process.env.PATH}`,
      FAKE_CLUSTER: file,
    },
  });
  const after = JSON.parse(fs.readFileSync(file, "utf8"));

  return {
    status: result.status,
    stdout: result.stdout,
    stderr: result.stderr,
    calls: after.calls,
    secret(name, namespace = NAMESPACE) {
      return after.secrets[`${namespace}/${name}`];
    },
    secrets: after.secrets,
  };
}

const GENERATED_KEY = /^[A-Za-z0-9]{32}$/;

describeWithHelm(
  "the hook Job that makes the chart's keys in the cluster (#12853)",
  () => {
    test("two renders with gitops argocd are the same, byte for byte, and hold no key", () => {
      const values = { gitops: "argocd", scale: "medium" };
      const first = renderText(values);

      expect(renderText(values)).toBe(first);

      const secrets = yaml
        .loadAll(first)
        .filter(Boolean)
        .filter((document) => {
          return document.kind === "Secret";
        })
        .map((document) => {
          return document.metadata.name;
        });

      // Only the hook's seed, which holds what the values set: here, nothing.
      expect(secrets).toEqual([SEED]);
    }, 120000);

    describe("with gitops argocd", () => {
      let hook;

      beforeAll(() => {
        hook = hookOf({ gitops: "argocd" });
      }, 120000);

      test("creates every Secret on an empty cluster, each key 32 letters and digits, and prints no value", () => {
        const result = runHook(hook);

        expect({ status: result.status, stderr: result.stderr }).toEqual({
          status: 0,
          stderr: "",
        });

        const keys = decoded(result.secret(`${RELEASE}-secrets`));

        expect(Object.keys(keys).sort()).toEqual([
          "encryption-secret",
          "global-runner-key",
          "oneuptime-secret",
          "probe-one",
          "register-probe-key",
          "setup-token",
        ]);
        for (const [name, key] of [
          ...Object.entries(keys),
          [
            "valkey-password",
            decoded(result.secret(`${RELEASE}-valkey`))["valkey-password"],
          ],
          [
            "postgres-password",
            decoded(result.secret(`${RELEASE}-postgresql`))[
              "postgres-password"
            ],
          ],
          [
            "admin-password",
            decoded(result.secret(`${RELEASE}-clickhouse`))["admin-password"],
          ],
        ]) {
          expect({ name, generated: GENERATED_KEY.test(key) }).toEqual({
            name,
            generated: true,
          });
          expect({ name, printed: result.stdout.includes(key) }).toEqual({
            name,
            printed: false,
          });
        }

        // Different keys, not one value written four times.
        expect(new Set(Object.values(keys)).size).toBe(6);

        expect(result.secret(`${RELEASE}-secrets`).metadata).toEqual({
          name: `${RELEASE}-secrets`,
          namespace: NAMESPACE,
          labels: { "app.kubernetes.io/managed-by": "Helm" },
          annotations: {
            "argocd.argoproj.io/compare-options": "IgnoreExtraneous",
            "argocd.argoproj.io/sync-options": "Prune=false,Delete=false",
            "helm.sh/resource-policy": "keep",
            "meta.helm.sh/release-name": RELEASE,
            "meta.helm.sh/release-namespace": NAMESPACE,
          },
        });
        expect(result.secret(`${RELEASE}-postgresql`).metadata.labels).toEqual({
          app: `${RELEASE}-postgresql`,
          "app.kubernetes.io/component": "postgresql",
          "app.kubernetes.io/managed-by": "Helm",
          "app.kubernetes.io/part-of": "oneuptime",
          appname: "oneuptime",
        });
        expect(result.stdout).toContain(
          `Created the Secret ${RELEASE}-secrets in ${NAMESPACE}, with oneuptime-secret (new), register-probe-key (new), encryption-secret (new), setup-token (new), probe-one (new), global-runner-key (new).`,
        );
      });

      test("changes nothing on the next run", () => {
        const first = runHook(hook);
        const made = Object.values(first.secrets).filter((secret) => {
          return secret.metadata.name !== SEED;
        });
        const second = runHook(hook, made);

        expect(second.status).toBe(0);
        expect(
          second.calls.filter((call) => {
            return !call.startsWith("get ");
          }),
        ).toEqual([]);
        for (const secret of made) {
          expect(second.secret(secret.metadata.name)).toEqual(secret);
        }
        expect(second.stdout).toContain(
          `Kept the Secret ${RELEASE}-secrets in ${NAMESPACE} as it is.`,
        );
      });

      test("keeps every key a Secret holds, and fills in only the missing ones", () => {
        const kept = stored(
          `${RELEASE}-secrets`,
          {
            "encryption-secret": "the key the data was written with",
            "probe-one": "the probe's own key",
          },
          { labels: { team: "platform" } },
        );
        const postgres = stored(`${RELEASE}-postgresql`, {
          "postgres-password": "the password initdb was given",
        });
        const result = runHook(hook, [kept, postgres]);

        expect(result.status).toBe(0);

        const keys = decoded(result.secret(`${RELEASE}-secrets`));

        expect(keys["encryption-secret"]).toBe(
          "the key the data was written with",
        );
        expect(keys["probe-one"]).toBe("the probe's own key");
        expect(keys["oneuptime-secret"]).toMatch(GENERATED_KEY);
        expect(keys["register-probe-key"]).toMatch(GENERATED_KEY);
        expect(keys["setup-token"]).toMatch(GENERATED_KEY);
        expect(keys["global-runner-key"]).toMatch(GENERATED_KEY);
        expect(result.secret(`${RELEASE}-postgresql`).data).toEqual(
          postgres.data,
        );
        // Its own labels stay; only Argo CD's marks are added.
        expect(result.secret(`${RELEASE}-secrets`).metadata).toEqual({
          name: `${RELEASE}-secrets`,
          namespace: NAMESPACE,
          labels: { team: "platform" },
          annotations: {
            "argocd.argoproj.io/compare-options": "IgnoreExtraneous",
            "argocd.argoproj.io/sync-options": "Prune=false,Delete=false",
          },
        });
        expect(result.stdout).toContain(
          `Wrote oneuptime-secret (new), register-probe-key (new), setup-token (new), global-runner-key (new) into the Secret ${RELEASE}-secrets in ${NAMESPACE}, and kept its other keys.`,
        );
      });

      test("takes the cache Valkey's password from <release>-redis, where releases before 13.0.0 kept it", () => {
        const result = runHook(hook, [
          stored(`${RELEASE}-redis`, { "redis-password": "the old password" }),
        ]);

        expect(result.status).toBe(0);
        expect(decoded(result.secret(`${RELEASE}-valkey`))).toEqual({
          "valkey-password": "the old password",
        });
      });

      test("marks a Secret an earlier render put in the manifest for Argo CD to keep, with the sync options it has", () => {
        const tracked = stored(
          `${RELEASE}-clickhouse`,
          { "admin-password": "kept" },
          {
            annotations: {
              "argocd.argoproj.io/sync-options": "ServerSideApply=true",
              "argocd.argoproj.io/tracking-id": `${RELEASE}:/Secret:${NAMESPACE}/${RELEASE}-clickhouse`,
            },
          },
        );
        const result = runHook(hook, [tracked]);

        expect(result.status).toBe(0);
        expect(
          result.secret(`${RELEASE}-clickhouse`).metadata.annotations,
        ).toEqual({
          "argocd.argoproj.io/compare-options": "IgnoreExtraneous",
          "argocd.argoproj.io/sync-options":
            "ServerSideApply=true,Prune=false,Delete=false",
          "argocd.argoproj.io/tracking-id": `${RELEASE}:/Secret:${NAMESPACE}/${RELEASE}-clickhouse`,
        });
        expect(decoded(result.secret(`${RELEASE}-clickhouse`))).toEqual({
          "admin-password": "kept",
        });
        expect(result.stdout).toContain(
          `Marked the Secret ${RELEASE}-clickhouse in ${NAMESPACE} for Argo CD to keep: it is not in the rendered manifest.`,
        );
      });

      test("stops at a Secret it cannot read, and writes nothing more", () => {
        const result = runHook(hook, [], [`${NAMESPACE}/${RELEASE}-valkey`]);

        expect(result.status).toBe(1);
        expect(result.stderr).toContain(
          `Could not read the Secret ${RELEASE}-valkey in the namespace ${NAMESPACE} (see the error above). Nothing more was written.`,
        );
        expect(result.secret(`${RELEASE}-secrets`)).toBeDefined();
        expect(result.secret(`${RELEASE}-postgresql`)).toBeUndefined();
        expect(result.secret(`${RELEASE}-clickhouse`)).toBeUndefined();
      });
    });

    test("writes a value set in the values, over the one the Secret holds, and leaves out a key a Secret of the user's serves", () => {
      const hook = hookOf({
        gitops: "argocd",
        oneuptimeSecret: "the cluster key from the values",
        probes: { one: { key: "the probe's key" } },
        externalSecrets: {
          encryptionSecret: {
            existingSecret: { name: "own-keys", passwordKey: "encryption" },
          },
        },
        postgresql: { auth: { existingSecret: { name: "own-postgres" } } },
      });
      const own = [
        stored("own-keys", { encryption: "the user's own key" }),
        stored("own-postgres", { "postgres-password": "the user's password" }),
      ];
      const result = runHook(hook, [
        ...own,
        stored(`${RELEASE}-secrets`, {
          "oneuptime-secret": "an older value",
          "probe-one": "the probe's key",
        }),
      ]);

      expect(result.status).toBe(0);

      const keys = decoded(result.secret(`${RELEASE}-secrets`));

      expect(keys["oneuptime-secret"]).toBe("the cluster key from the values");
      expect(keys["probe-one"]).toBe("the probe's key");
      expect(keys["encryption-secret"]).toBeUndefined();
      expect(result.stdout).toContain(
        `Wrote oneuptime-secret (set in the values), register-probe-key (new), setup-token (new), global-runner-key (new) into the Secret ${RELEASE}-secrets in ${NAMESPACE}, and kept its other keys.`,
      );
      // Already holds the value the values set: not written again.
      expect(result.stdout).not.toContain("probe-one");
      expect(result.stdout).not.toContain("the cluster key from the values");

      // The user's own Secrets: never read, never written, as they were.
      for (const secret of own) {
        expect(result.secret(secret.metadata.name)).toEqual(secret);
        expect(
          result.calls.filter((call) => {
            return call.includes(` ${secret.metadata.name} `);
          }),
        ).toEqual([]);
      }
      expect(result.secret(`${RELEASE}-postgresql`)).toBeUndefined();
    }, 120000);

    test("creates the CloudNativePG superuser's basic-auth Secret with its username and password at once", () => {
      const hook = hookOf({
        gitops: "argocd",
        postgresOperator: { cnpg: { enabled: true } },
      });
      const result = runHook(hook);

      expect(result.status).toBe(0);

      const superuser = result.secret(`${RELEASE}-postgresql-cnpg-superuser`);

      expect(superuser.type).toBe("kubernetes.io/basic-auth");
      expect(decoded(superuser).username).toBe("postgres");
      expect(decoded(superuser).password).toMatch(GENERATED_KEY);
      expect(superuser.metadata.labels["cnpg.io/reload"]).toBe("true");
    }, 120000);

    test("with secrets.generateInCluster alone, leaves Argo CD's annotations alone", () => {
      const hook = hookOf({ secrets: { generateInCluster: true } });
      const result = runHook(hook, [
        stored(`${RELEASE}-postgresql`, { "postgres-password": "kept" }),
      ]);

      expect(result.status).toBe(0);
      expect(result.secret(`${RELEASE}-postgresql`).metadata.annotations).toBe(
        undefined,
      );
      expect(result.secret(`${RELEASE}-secrets`).metadata.annotations).toEqual({
        "helm.sh/resource-policy": "keep",
        "meta.helm.sh/release-name": RELEASE,
        "meta.helm.sh/release-namespace": NAMESPACE,
      });
      expect(
        result.calls.filter((call) => {
          return call.startsWith("patch ");
        }),
      ).toEqual([]);
    }, 120000);
  },
);
