/*
 * The credentials of OneUptime's integrations, set in the chart's values,
 * are in no pod spec (#12865).
 *
 * Set inline, the GitHub App's client secret, private key and webhook secret
 * and billing's private key and webhook secret were plain `value:`s in the
 * spec of every pod that runs the server's code: whoever could read a
 * Deployment or a Job could read them, Kubernetes' built-in `view` role
 * (which cannot read Secrets), kubectl describe and Argo CD's UI among them.
 * The chart keeps them in the Secret <release>-integrations, which the pods
 * read with secretKeyRef (templates/_integrations.tpl).
 *
 * tests/integration-credentials_test.yaml holds the wiring template by
 * template; helm-unittest only sees the templates a test names. Here the
 * whole chart is rendered with every workload switched on, so a workload
 * added later that renders a credential as a value fails too.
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

const HELM_PROBE = spawnSync("helm", ["version", "--short"], {
  encoding: "utf8",
});
const HELM_MISSING = Boolean(HELM_PROBE.error) || HELM_PROBE.status !== 0;

if (HELM_MISSING && !process.env.CI) {
  // eslint-disable-next-line no-console
  console.warn(
    "Where the integrations' credentials land is not checked: helm is not on PATH (CI has it, see .github/workflows/test.ops.yaml).",
  );
}

const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;

// Each credential: the value that sets it, the variable that reads it, and a
// value nothing else in the chart renders, so every place it lands is found.
const CREDENTIALS = [
  ["gitHubApp.clientSecret", "GITHUB_APP_CLIENT_SECRET"],
  ["gitHubApp.privateKey", "GITHUB_APP_PRIVATE_KEY"],
  ["gitHubApp.webhookSecret", "GITHUB_APP_WEBHOOK_SECRET"],
  ["billing.privateKey", "BILLING_PRIVATE_KEY"],
  ["billing.webhookSecret", "BILLING_WEBHOOK_SECRET"],
].map(([setting, variable]) => {
  return {
    setting,
    variable,
    sentinel: `sentinel-${setting.replace(/\./g, "-")}-4f2d9a`,
  };
});

// Every workload the chart runs, switched on at once.
const ALL_ON = {
  worker: { enabled: true },
  home: { enabled: true },
  telemetryWriter: { enabled: true },
  testServer: { enabled: true },
  billing: { enabled: true },
};

const WORKLOAD_KINDS = [
  "Deployment",
  "StatefulSet",
  "DaemonSet",
  "Job",
  "CronJob",
];

let workDir;

beforeAll(() => {
  workDir = fs.mkdtempSync(path.join(os.tmpdir(), "integration-credentials-"));
});

afterAll(() => {
  fs.rmSync(workDir, { recursive: true, force: true });
});

function setPath(target, dotted, value) {
  const keys = dotted.split(".");
  let node = target;
  for (const key of keys.slice(0, -1)) {
    node[key] = node[key] || {};
    node = node[key];
  }
  node[keys[keys.length - 1]] = value;
}

function render(values) {
  const file = path.join(workDir, "values.json");
  fs.writeFileSync(file, JSON.stringify(values));

  const result = spawnSync(
    "helm",
    [
      "template",
      RELEASE,
      ONEUPTIME_CHART,
      "--namespace",
      "oneuptime",
      "--values",
      file,
    ],
    { encoding: "utf8", maxBuffer: 64 * 1024 * 1024 },
  );

  expect({
    status: result.status,
    error: result.status === 0 ? "" : result.stderr,
  }).toEqual({ status: 0, error: "" });

  return yaml.loadAll(result.stdout).filter(Boolean);
}

function withSentinels(extra = {}) {
  const values = JSON.parse(JSON.stringify(ALL_ON));
  for (const credential of CREDENTIALS) {
    setPath(values, credential.setting, credential.sentinel);
  }
  return { ...values, ...extra };
}

// Every container's env entries of every workload, as [workload, entry].
function envEntries(documents) {
  const entries = [];
  for (const document of documents) {
    if (!WORKLOAD_KINDS.includes(document.kind)) {
      continue;
    }
    const template =
      document.kind === "CronJob"
        ? document.spec.jobTemplate.spec.template
        : document.spec.template;
    const containers = [
      ...(template.spec.initContainers || []),
      ...(template.spec.containers || []),
    ];
    for (const container of containers) {
      for (const entry of container.env || []) {
        entries.push([`${document.kind}/${document.metadata.name}`, entry]);
      }
    }
  }
  return entries;
}

describeWithHelm("the integrations' credentials set in the values", () => {
  test("are in no document but the Secret <release>-integrations", () => {
    const documents = render(withSentinels());
    const holders = [];

    for (const document of documents) {
      const text = JSON.stringify(document);
      for (const credential of CREDENTIALS) {
        if (text.includes(credential.sentinel)) {
          holders.push(
            `${document.kind}/${document.metadata.name}: ${credential.setting}`,
          );
        }
      }
    }

    expect(holders.sort()).toEqual(
      CREDENTIALS.map((credential) => {
        return `Secret/${RELEASE}-integrations: ${credential.setting}`;
      }).sort(),
    );
  });

  test("are kept there under the name of the variable that reads each, as set", () => {
    const secret = render(withSentinels()).find((document) => {
      return (
        document.kind === "Secret" &&
        document.metadata.name === `${RELEASE}-integrations`
      );
    });

    expect(secret.stringData).toEqual(
      Object.fromEntries(
        CREDENTIALS.map((credential) => {
          return [credential.variable, credential.sentinel];
        }),
      ),
    );
  });

  test("are read from it by every entry of every workload that has one", () => {
    const misread = [];
    let entries = 0;

    for (const [workload, entry] of envEntries(render(withSentinels()))) {
      const credential = CREDENTIALS.find((each) => {
        return each.variable === entry.name;
      });
      if (!credential) {
        continue;
      }
      entries += 1;
      const ref = (entry.valueFrom || {}).secretKeyRef || {};
      if (
        entry.value !== undefined ||
        ref.name !== `${RELEASE}-integrations` ||
        ref.key !== credential.variable
      ) {
        misread.push(`${workload} ${entry.name}: ${JSON.stringify(entry)}`);
      }
    }

    expect(misread).toEqual([]);
    // The app, home, telemetry writer, test server, worker and migrate Job
    // read each of the five.
    expect(entries).toBeGreaterThanOrEqual(CREDENTIALS.length * 5);
  });

  test("are not given to the nginx gateway, nor is any other integration's credential", () => {
    const documents = render(
      withSentinels({
        slackApp: { clientSecret: "slack-client-secret" },
        twilio: {
          accountSid: "AC00000000000000000000000000000000",
          authToken: "twilio-auth-token",
        },
      }),
    );
    const gateway = envEntries(documents)
      .filter(([workload]) => {
        return workload === `Deployment/${RELEASE}-nginx`;
      })
      .map(([, entry]) => {
        return entry.name;
      });

    const integrations = new Set([
      ...CREDENTIALS.map((credential) => {
        return credential.variable;
      }),
      "SLACK_APP_CLIENT_SECRET",
      "GLOBAL_TWILIO_AUTH_TOKEN",
      "ONEUPTIME_INTEGRATIONS_REVISION",
    ]);

    // The gateway's entries were found, and none is an integration's.
    expect(gateway).toContain("DATABASE_PASSWORD");
    expect(
      gateway.filter((name) => {
        return integrations.has(name);
      }),
    ).toEqual([]);
  });
});
