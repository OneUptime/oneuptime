/*
 * The credentials set in the chart's values are in no pod spec (#12865).
 *
 * Set inline, each credential was a plain `value:` in the spec of every pod
 * that reads it: whoever could read a Deployment, a Job or a CronJob could
 * read it, Kubernetes' built-in `view` role (which cannot read Secrets),
 * kubectl describe and Argo CD's UI among them. The chart keeps the
 * credentials of the integrations (the GitHub App, Slack, Microsoft Teams,
 * Zoom, Google Meet, the sign-in apps, Cloud Connect, the cloud marketplaces,
 * Twilio, email, billing), the headers of OneUptime's own telemetry and the
 * secrets of web push, Let's Encrypt, CAPTCHA, Google Analytics, the marketing
 * and inbound email webhooks, Expo, the queue dashboard and the e2e cron in
 * the Secret <release>-integrations, which the pods read with secretKeyRef
 * (templates/_integrations.tpl). The LLM's API key and Hugging Face token
 * were already in <release>-vllm, and are held to the same here.
 *
 * The nginx gateway reads none of the integrations, checks no CAPTCHA, sends
 * no web push, no mobile push and no analytics: it gets none of those, only
 * the telemetry headers and the Let's Encrypt account key, from the Secret.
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
const INTEGRATIONS = `${RELEASE}-integrations`;

const HELM_PROBE = spawnSync("helm", ["version", "--short"], {
  encoding: "utf8",
});
const HELM_MISSING = Boolean(HELM_PROBE.error) || HELM_PROBE.status !== 0;

if (HELM_MISSING && !process.env.CI) {
  // eslint-disable-next-line no-console
  console.warn(
    "Where the credentials set in the values land is not checked: helm is not on PATH (CI has it, see .github/workflows/test.ops.yaml).",
  );
}

const describeWithHelm =
  HELM_MISSING && !process.env.CI ? describe.skip : describe;

/*
 * Each credential: the value that sets it, the Secret that keeps it, and the
 * variables that read it there, each with its key. A credential of
 * <release>-integrations is kept under the name of the one variable that
 * reads it. Each gets a value nothing else in the chart renders, so every
 * place it lands is found.
 */
function inIntegrations(setting, variable) {
  return { setting, secret: INTEGRATIONS, reads: [[variable, variable]] };
}

const CREDENTIALS = [
  inIntegrations("gitHubApp.clientSecret", "GITHUB_APP_CLIENT_SECRET"),
  inIntegrations("gitHubApp.privateKey", "GITHUB_APP_PRIVATE_KEY"),
  inIntegrations("gitHubApp.webhookSecret", "GITHUB_APP_WEBHOOK_SECRET"),
  inIntegrations("billing.privateKey", "BILLING_PRIVATE_KEY"),
  inIntegrations("billing.webhookSecret", "BILLING_WEBHOOK_SECRET"),
  inIntegrations(
    "openTelemetryExporter.headers",
    "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
  ),
  inIntegrations("twilio.authToken", "GLOBAL_TWILIO_AUTH_TOKEN"),
  inIntegrations("email.smtp.password", "GLOBAL_EMAIL_SMTP_PASSWORD"),
  inIntegrations(
    "email.smtp.oauth.clientSecret",
    "GLOBAL_EMAIL_SMTP_OAUTH_CLIENT_SECRET",
  ),
  inIntegrations("email.sendgrid.apiKey", "GLOBAL_EMAIL_SENDGRID_API_KEY"),
  inIntegrations(
    "email.amazonSes.secretAccessKey",
    "GLOBAL_EMAIL_AMAZON_SES_SECRET_ACCESS_KEY",
  ),
  inIntegrations("email.mailgun.apiKey", "GLOBAL_EMAIL_MAILGUN_API_KEY"),
  inIntegrations(
    "email.postmark.serverToken",
    "GLOBAL_EMAIL_POSTMARK_SERVER_TOKEN",
  ),
  inIntegrations("email.resend.apiKey", "GLOBAL_EMAIL_RESEND_API_KEY"),
  inIntegrations("slackApp.clientSecret", "SLACK_APP_CLIENT_SECRET"),
  inIntegrations("slackApp.signingSecret", "SLACK_APP_SIGNING_SECRET"),
  inIntegrations(
    "microsoftTeamsApp.clientSecret",
    "MICROSOFT_TEAMS_APP_CLIENT_SECRET",
  ),
  inIntegrations("zoomApp.clientSecret", "ZOOM_APP_CLIENT_SECRET"),
  inIntegrations("zoomApp.webhookSecretToken", "ZOOM_APP_WEBHOOK_SECRET_TOKEN"),
  inIntegrations("googleMeetApp.clientSecret", "GOOGLE_MEET_APP_CLIENT_SECRET"),
  inIntegrations(
    "microsoftTeamsMeetingsApp.clientSecret",
    "MICROSOFT_TEAMS_MEETINGS_APP_CLIENT_SECRET",
  ),
  inIntegrations(
    "cloudConnect.aws.secretAccessKey",
    "CLOUD_CONNECT_AWS_SECRET_ACCESS_KEY",
  ),
  inIntegrations(
    "microsoftSignInApp.clientSecret",
    "MICROSOFT_SIGN_IN_CLIENT_SECRET",
  ),
  inIntegrations(
    "googleSignInApp.clientSecret",
    "GOOGLE_SIGN_IN_CLIENT_SECRET",
  ),
  inIntegrations(
    "cloudMarketplace.aws.secretAccessKey",
    "AWS_MARKETPLACE_SECRET_ACCESS_KEY",
  ),
  inIntegrations(
    "cloudMarketplace.aws.eventsSecret",
    "AWS_MARKETPLACE_EVENTS_SECRET",
  ),
  inIntegrations(
    "cloudMarketplace.azure.clientSecret",
    "AZURE_MARKETPLACE_CLIENT_SECRET",
  ),
  inIntegrations(
    "cloudMarketplace.googleCloud.serviceAccountKey",
    "GOOGLE_CLOUD_MARKETPLACE_SERVICE_ACCOUNT_KEY",
  ),
  inIntegrations(
    "cloudMarketplace.vercel.clientSecret",
    "VERCEL_MARKETPLACE_CLIENT_SECRET",
  ),
  inIntegrations("vapid.privateKey", "VAPID_PRIVATE_KEY"),
  inIntegrations("letsEncrypt.accountKey", "LETS_ENCRYPT_ACCOUNT_KEY"),
  inIntegrations("captcha.secretKey", "CAPTCHA_SECRET_KEY"),
  inIntegrations(
    "analytics.googleAnalytics.measurementProtocolApiSecret",
    "GOOGLE_ANALYTICS_MEASUREMENT_PROTOCOL_API_SECRET",
  ),
  inIntegrations("marketing.webhook.secret", "MARKETING_WEBHOOK_SECRET"),
  inIntegrations("inboundEmail.webhookSecret", "INBOUND_EMAIL_WEBHOOK_SECRET"),
  inIntegrations("expo.accessToken", "EXPO_ACCESS_TOKEN"),
  inIntegrations("queueDashboard.secret", "QUEUE_DASHBOARD_SECRET"),
  inIntegrations(
    "cronJobs.e2e.registeredUserPassword",
    "E2E_TEST_REGISTERED_USER_PASSWORD",
  ),
  {
    setting: "vllm.apiKey",
    secret: `${RELEASE}-vllm`,
    reads: [
      ["VLLM_API_KEY", "api-key"],
      ["GLOBAL_LLM_PROVIDER_API_KEY", "api-key"],
    ],
  },
  {
    setting: "vllm.huggingFace.token",
    secret: `${RELEASE}-vllm`,
    reads: [
      ["HF_TOKEN", "hf-token"],
      ["HUGGING_FACE_HUB_TOKEN", "hf-token"],
    ],
  },
].map((credential) => {
  return {
    ...credential,
    sentinel: `sentinel-${credential.setting.replace(/\./g, "-")}-4f2d9a`,
  };
});

// What the nginx gateway reads of them: the headers of its own telemetry, and
// the account key its certificate jobs share the code of.
const GATEWAY_READS = [
  "OPENTELEMETRY_EXPORTER_OTLP_HEADERS",
  "LETS_ENCRYPT_ACCOUNT_KEY",
];

// Every workload the chart runs, switched on at once, and what the
// credentials above need beside them to be read at all: Twilio's account,
// the server type the email settings describe, the e2e cron.
const ALL_ON = {
  worker: { enabled: true },
  home: { enabled: true },
  telemetryWriter: { enabled: true },
  testServer: { enabled: true },
  billing: { enabled: true },
  vllm: { enabled: true },
  twilio: { accountSid: "AC00000000000000000000000000000000" },
  email: {
    serverType: "custom-smtp",
    smtp: { host: "smtp.example.com", username: "mailer" },
  },
  cronJobs: { e2e: { enabled: true } },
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

function withSentinels() {
  const values = JSON.parse(JSON.stringify(ALL_ON));
  for (const credential of CREDENTIALS) {
    setPath(values, credential.setting, credential.sentinel);
  }
  return values;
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

function gatewayEntries(documents) {
  return envEntries(documents)
    .filter(([workload]) => {
      return workload === `Deployment/${RELEASE}-nginx`;
    })
    .map(([, entry]) => {
      return entry;
    });
}

describeWithHelm("the credentials set in the values", () => {
  let documents;

  beforeAll(() => {
    documents = render(withSentinels());
  });

  test("are in no document but the Secret that keeps each", () => {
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
        return `Secret/${credential.secret}: ${credential.setting}`;
      }).sort(),
    );
  });

  test("are kept in <release>-integrations under the name of the variable that reads each, as set", () => {
    const secret = documents.find((document) => {
      return (
        document.kind === "Secret" && document.metadata.name === INTEGRATIONS
      );
    });

    expect(secret.stringData).toEqual(
      Object.fromEntries(
        CREDENTIALS.filter((credential) => {
          return credential.secret === INTEGRATIONS;
        }).map((credential) => {
          return [credential.reads[0][0], credential.sentinel];
        }),
      ),
    );
  });

  test("are read from it by every entry of every workload that has one, and each by some workload", () => {
    const misread = [];
    const readers = Object.fromEntries(
      CREDENTIALS.map((credential) => {
        return [credential.setting, 0];
      }),
    );

    for (const [workload, entry] of envEntries(documents)) {
      for (const credential of CREDENTIALS) {
        const read = credential.reads.find(([variable]) => {
          return variable === entry.name;
        });
        if (!read) {
          continue;
        }
        readers[credential.setting] += 1;
        const ref = (entry.valueFrom || {}).secretKeyRef || {};
        if (
          entry.value !== undefined ||
          ref.name !== credential.secret ||
          ref.key !== read[1]
        ) {
          misread.push(`${workload} ${entry.name}: ${JSON.stringify(entry)}`);
        }
      }
    }

    expect(misread).toEqual([]);
    // A credential kept but read by no workload would be a variable renamed
    // on one side only.
    expect(
      Object.entries(readers)
        .filter(([, count]) => {
          return count === 0;
        })
        .map(([setting]) => {
          return setting;
        }),
    ).toEqual([]);
    // The app, home, telemetry writer, test server, worker and migrate Job
    // read each of the server's.
    expect(readers["gitHubApp.privateKey"]).toBeGreaterThanOrEqual(5);
    expect(readers["captcha.secretKey"]).toBeGreaterThanOrEqual(5);
  });

  test("are not given to the nginx gateway, but the two it reads, from the Secret", () => {
    const gateway = gatewayEntries(documents);
    const names = gateway.map((entry) => {
      return entry.name;
    });
    const unread = new Set(
      CREDENTIALS.flatMap((credential) => {
        return credential.reads.map(([variable]) => {
          return variable;
        });
      }).filter((variable) => {
        return !GATEWAY_READS.includes(variable);
      }),
    );

    // The gateway's entries were found, and none is a credential it does
    // not read.
    expect(names).toContain("DATABASE_PASSWORD");
    expect(
      names.filter((name) => {
        return unread.has(name);
      }),
    ).toEqual([]);

    expect(
      gateway
        .filter((entry) => {
          return GATEWAY_READS.includes(entry.name);
        })
        .map((entry) => {
          return [entry.name, entry.valueFrom];
        })
        .sort(),
    ).toEqual(
      GATEWAY_READS.map((name) => {
        return [name, { secretKeyRef: { name: INTEGRATIONS, key: name } }];
      }).sort(),
    );
  });

  // Not by the value of a credential only the server's pods read: a new
  // Slack secret restarts the server, not the gateway.
  test("restart the nginx gateway only when one of the two it reads changes", () => {
    const revision = (values) => {
      const entry = gatewayEntries(render(values)).find((each) => {
        return each.name === "ONEUPTIME_INTEGRATIONS_REVISION";
      });
      return entry && entry.value;
    };

    const values = withSentinels();
    const before = revision(values);
    setPath(values, "slackApp.clientSecret", "another-slack-client-secret");
    setPath(values, "captcha.secretKey", "another-captcha-secret-key");
    const otherChanged = revision(values);
    setPath(values, "letsEncrypt.accountKey", "another-account-key");
    const accountKeyChanged = revision(values);

    expect(before).toMatch(/^[0-9a-f]{64}$/);
    expect(otherChanged).toBe(before);
    expect(accountKeyChanged).not.toBe(before);
  });
});
