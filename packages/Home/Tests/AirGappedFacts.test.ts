import {
  AIR_GAPPED_VERIFY_COMMAND,
  AIR_GAPPED_LLM_PROVIDER_ENV,
  AIR_GAPPED_REGISTRY,
  AIR_GAPPED_VALUES_YAML,
  AirGappedAiOptions,
  AirGappedAiSafety,
  AirGappedAiSetup,
  AirGappedCapabilities,
  AirGappedCapability,
  AirGappedCompliance,
  AirGappedCompliancePoint,
  AirGappedConnection,
  AirGappedConnections,
  AirGappedDocs,
  AirGappedEvidence,
  AirGappedEvidenceItems,
  AirGappedFaq,
  AirGappedFaqs,
  AirGappedSteps,
  AirGappedUpgradeNote,
  CHART_SIGNING_KEY_FINGERPRINT,
  CHART_SIGNING_KEY_URL,
  fingerprintHalves,
  plainText,
} from "../Utils/AirGapped";
import { Claim, getClaim } from "../Utils/Claims";
import LlmType from "Common/Types/LLM/LlmType";
import MonitorType from "Common/Types/Monitor/MonitorType";
import {
  CALL_AND_SMS_PROVIDERS,
  CallAndSmsProvider,
  DEFAULT_CALL_AND_SMS_PROVIDER,
} from "Common/Types/CallAndSMS/CallAndSmsProvider";
import { describe, expect, test } from "@jest/globals";
import fs from "fs";
import path from "path";

/*
 * EVERY CLAIM ON THE AIR-GAPPED PAGE, HELD TO THE FILE THAT MAKES IT TRUE.
 *
 * The page (/enterprise/air-gapped, Utils/AirGapped.ts) tells a buyer whose
 * network never reaches the internet what works there and exactly what to
 * set. Each statement rests on a chart value, a line of product code, a docs
 * page or a governed claim, and each test here reads that file - as text,
 * the way Tests/DocsLinks.test.ts reads the docs: this job installs only
 * Home's and Common's dependencies. When a fact moves (a chart value is
 * renamed, the probe image drops a browser, a new default calls out), the
 * test that pins it fails, naming the file and the words it no longer has,
 * and the sentence of the page to change with it.
 */

const REPO_ROOT: string = path.join(__dirname, "..", "..", "..");
const HAS_EE: boolean = fs.existsSync(path.join(REPO_ROOT, "ee"));

const CHART: string = "HelmChart/Public/oneuptime";
const CHART_VALUES: string = `${CHART}/values.yaml`;
const CHART_HELPERS: string = `${CHART}/charts/oneuptime-partials/templates/_helpers.tpl`;
const CLAMAV_TEMPLATE: string = `${CHART}/templates/clamav.yaml`;
const CHART_CONFIGURATION: string = `${CHART}/docs/configuration.md`;
const AIR_GAPPED_VALUES_FILE: string = "HelmChart/Tests/air-gapped-values.yaml";
const AIR_GAPPED_SUITE: string = "HelmChart/Tests/suites/air-gapped.sh";
const ENVIRONMENT_CONFIG: string =
  "packages/Common/Server/EnvironmentConfig.ts";
const UPDATE_CHECK_JOB: string =
  "packages/App/FeatureSet/Workers/Jobs/InstanceUpdate/CheckForNewVersion.ts";
const CHECK_IN_JOB: string =
  "packages/App/FeatureSet/Workers/Jobs/InstanceCheckIn/CheckIn.ts";
// Where the check-in goes, which the Network check asks too (#12982).
const CHECK_IN_URL: string = "packages/Common/Server/Utils/InstanceCheckIn.ts";
const SIGN_UP_API: string =
  "packages/App/FeatureSet/Identity/API/Authentication.ts";
const REGISTER_PAGE: string =
  "packages/App/FeatureSet/Accounts/src/Pages/Register.tsx";
const UI_CONFIG: string = "packages/Common/UI/Config.ts";
const RELEASE_WORKFLOW: string = ".github/workflows/release.yml";
const BUILD_IMAGES: string = "Scripts/GHA/build_docker_images.sh";

// A quoted https:// address in source, and the suites the helm-test job runs.
const QUOTED_HTTPS_ADDRESS: RegExp = /"(https:\/\/[^"\s]+)"/g;

const fileCache: Map<string, string> = new Map<string, string>();

function repoFile(relativePath: string): string {
  if (!fileCache.has(relativePath)) {
    fileCache.set(
      relativePath,
      fs.readFileSync(path.join(REPO_ROOT, relativePath), "utf8"),
    );
  }

  return fileCache.get(relativePath)!;
}

function repoPathExists(relativePath: string): boolean {
  return fs.existsSync(path.join(REPO_ROOT, relativePath));
}

function docsPagePath(page: string): string {
  return `packages/App/FeatureSet/Docs/Content/en/${page}.md`;
}

/*
 * The file says these words. A failure names the file and the words, not
 * the whole file.
 */
function expectFileToSay(relativePath: string, words: string): void {
  expect([relativePath, words, repoFile(relativePath).includes(words)]).toEqual(
    [relativePath, words, true],
  );
}

function expectFileNotToSay(relativePath: string, words: string): void {
  expect([relativePath, words, repoFile(relativePath).includes(words)]).toEqual(
    [relativePath, words, false],
  );
}

function expectTextToSay(label: string, text: string, words: string): void {
  expect([label, words, text.includes(words)]).toEqual([label, words, true]);
}

// Lines of a YAML file without its comment lines, trimmed.
function withoutComments(yaml: string): string {
  return yaml
    .split("\n")
    .filter((line: string): boolean => {
      return !line.trimStart().startsWith("#");
    })
    .join("\n")
    .trim();
}

/*
 * The section of a markdown file under `heading` ("## X"): from the heading
 * to the next heading of its level or above. A heading the file lacks fails,
 * naming it.
 */
function sectionOf(relativePath: string, heading: string): string {
  const markdown: string = repoFile(relativePath);
  const start: number = markdown.indexOf(`\n${heading}\n`);

  expect([relativePath, heading, start >= 0]).toEqual([
    relativePath,
    heading,
    true,
  ]);

  const level: number = heading.indexOf(" ");
  const rest: string = markdown.slice(start + heading.length + 2);
  const end: number = rest.search(new RegExp(`\\n#{1,${level}} `));

  return end === -1 ? rest : rest.slice(0, end);
}

// The first cell of each body row of the first table in a piece of markdown.
function firstCells(markdown: string): Array<string> {
  const rows: Array<string> = [];
  let inTable: boolean = false;

  for (const line of markdown.split("\n")) {
    if (!line.startsWith("|")) {
      if (inTable) {
        break;
      }

      continue;
    }

    inTable = true;
    rows.push(line);
  }

  // Past the header and the delimiter row.
  return rows.slice(2).map((row: string): string => {
    return row.split("|")[1]!.trim();
  });
}

function connection(key: string): AirGappedConnection {
  const found: AirGappedConnection | undefined = AirGappedConnections.find(
    (entry: AirGappedConnection): boolean => {
      return entry.key === key;
    },
  );

  expect([key, Boolean(found)]).toEqual([key, true]);

  return found!;
}

function capability(key: string): string {
  return AirGappedCapabilities.find((entry: AirGappedCapability): boolean => {
    return entry.key === key;
  })!.description;
}

function compliancePoint(key: string): string {
  return AirGappedCompliance.find(
    (entry: AirGappedCompliancePoint): boolean => {
      return entry.key === key;
    },
  )!.description;
}

function faqAnswer(question: string): string {
  return AirGappedFaqs.find((faq: AirGappedFaq): boolean => {
    return faq.question === question;
  })!.answer;
}

describe("the values the page shows are the values the chart is tested with", () => {
  test("the page's values.yaml is HelmChart/Tests/air-gapped-values.yaml, comments aside", () => {
    expect(AIR_GAPPED_VALUES_YAML).toBe(
      withoutComments(repoFile(AIR_GAPPED_VALUES_FILE)),
    );
  });

  test("the chart's air-gapped suite renders that file, and the helm-test job runs it", () => {
    expectFileToSay(
      AIR_GAPPED_SUITE,
      'AIR_GAPPED_VALUES="${TESTS_DIR}/air-gapped-values.yaml"',
    );
    expectFileToSay(AIR_GAPPED_SUITE, `REGISTRY="${AIR_GAPPED_REGISTRY}"`);
    expectFileToSay(AIR_GAPPED_SUITE, 'PULL_SECRET="internal-registry"');

    // The suites the helm-test job runs: run.sh's ALL_SUITES=(...) line.
    const allSuites: string | undefined = repoFile("HelmChart/Tests/run.sh")
      .split("\n")
      .find((line: string): boolean => {
        return line.startsWith("ALL_SUITES=(") && line.endsWith(")");
      });

    expect(allSuites).toBeDefined();
    expect(allSuites!.slice("ALL_SUITES=(".length, -1).split(" ")).toContain(
      "air-gapped",
    );
    expectFileToSay("HelmChart/README.md", "| `air-gapped`");
  });

  test("the suite checks each thing the caption under the values promises", () => {
    // "every image comes from your registry"
    expectFileToSay(
      AIR_GAPPED_SUITE,
      "every image of every workload comes from",
    );
    // "every pod gets the pull secret"
    expectFileToSay(AIR_GAPPED_SUITE, "gets the ${PULL_SECRET} pull secret");
    // "the update check and the daily check-in are off"
    expectFileToSay(
      AIR_GAPPED_SUITE,
      "the app is told the update check is off",
    );
    expectFileToSay(
      AIR_GAPPED_SUITE,
      "the app is told the daily check-in is off",
    );
    // "no probe is given a public nameserver"
    expectFileToSay(
      AIR_GAPPED_SUITE,
      "no probe is given a nameserver of its own",
    );
    // "probes and webhooks may reach private addresses"
    expectFileToSay(
      AIR_GAPPED_SUITE,
      "every probe may check private addresses",
    );
    expectFileToSay(
      AIR_GAPPED_SUITE,
      "the app lets webhooks reach private addresses",
    );
    // ...and the stock render the suite contrasts it with refuses both.
    expectFileToSay(
      AIR_GAPPED_SUITE,
      "a stock probe refuses private addresses",
    );
    expectFileToSay(
      AIR_GAPPED_SUITE,
      "a stock install refuses webhooks to private addresses",
    );
  });

  test("the values the snippet changes are the chart's own keys and defaults", () => {
    /*
     * global.imageRegistry starts empty, under global:, beside the chart's
     * own Docker Hub registry for OneUptime's images.
     */
    expectFileToSay(CHART_VALUES, "global:\n  storageClass:\n");
    expectFileToSay(CHART_VALUES, '  imageRegistry: ""\n');
    expectFileToSay(
      CHART_VALUES,
      "image:\n  registry: docker.io\n  repository: oneuptime",
    );
    expectFileToSay(CHART_VALUES, "    repository: postgres\n");
    expectFileToSay(
      CHART_VALUES,
      "    repository: clickhouse/clickhouse-server\n",
    );
    expectFileToSay(CHART_VALUES, "    repository: valkey/valkey\n");
    expectFileToSay(CHART_VALUES, "updateCheck:\n  disabled: false\n  url:");
    expectFileToSay(CHART_VALUES, "instanceCheckIn:\n  disabled: false\n");
    expectFileToSay(CHART_VALUES, "# imagePullSecrets:");
    // The chart's probe is probes.one, and both private-address switches start off.
    expectFileToSay(CHART_VALUES, "probes:\n  one:\n");
    expectFileToSay(CHART_VALUES, "    allowPrivateNetworkMonitors: false\n");
    expectFileToSay(CHART_VALUES, "webhooks:\n");
    expectFileToSay(CHART_VALUES, "  allowPrivateNetwork: false\n");
  });

  test("every pod template the chart has takes the chart-wide pull secrets", () => {
    let templates: string = path.join(REPO_ROOT, CHART, "templates");
    const podTemplates: Array<string> = [];

    const walk: (directory: string) => void = (directory: string): void => {
      for (const entry of fs.readdirSync(directory, { withFileTypes: true })) {
        const full: string = path.join(directory, entry.name);

        if (entry.isDirectory()) {
          walk(full);
          continue;
        }

        const source: string = fs.readFileSync(full, "utf8");

        if (!source.includes("containers:")) {
          continue;
        }

        const name: string = path.relative(templates, full);

        podTemplates.push(name);
        expect([name, source.includes("Values.imagePullSecrets")]).toEqual([
          name,
          true,
        ]);
      }
    };

    walk(templates);
    // The chart's partials, a library subchart of their own (#13471).
    templates = path.join(
      REPO_ROOT,
      CHART,
      "charts/oneuptime-partials/templates",
    );
    walk(templates);

    // The shared deployment helper, the datastores and the test hook among them.
    expect(podTemplates).toEqual(
      expect.arrayContaining([
        "_helpers.tpl",
        "postgresql-statefulset.yaml",
        "clickhouse-statefulset.yaml",
        "valkey-statefulset.yaml",
        path.join("tests", "test.yaml"),
      ]),
    );
  });
});

describe("step 1: mirror the images", () => {
  test("OneUptime's images are published to Docker Hub and the GitHub Container Registry", () => {
    expectFileToSay(BUILD_IMAGES, '--tag "oneuptime/${IMAGE}:');
    expectFileToSay(BUILD_IMAGES, '--tag "ghcr.io/oneuptime/${IMAGE}:');
    expect(AirGappedSteps[0]!.description).toContain(
      "from Docker Hub or the GitHub Container Registry",
    );
  });

  test("global.imageRegistry, or else image.registry, and image.repository build every OneUptime image's reference", () => {
    expectFileToSay(
      CHART_HELPERS,
      '$registry := include "oneuptime.globalImageRegistry" (dict "Values" $values) | default $values.image.registry',
    );
    expectFileToSay(
      CHART_HELPERS,
      'printf "%s/%s/%s:%s" $registry $values.image.repository $imageName',
    );
  });

  test("global.imageRegistry goes in front of every other image the chart builds, unless it already names a registry", () => {
    expectFileToSay(CHART_HELPERS, 'printf "%s/%s" $registry .Default');
    expectFileToSay(
      CHART_HELPERS,
      '(or (contains "." $first) (contains ":" $first) (eq $first "localhost"))',
    );
    // The chart's own tests: the registry in front of PostgreSQL, ClickHouse and Valkey.
    expectFileToSay(
      `${CHART}/tests/global-image-registry_test.yaml`,
      "value: registry.example.com/postgres:15",
    );
  });

  test("the bundled datastores take their image from their own image.repository", () => {
    expectFileToSay(
      `${CHART}/templates/postgresql-statefulset.yaml`,
      ".Values.postgresql.image.repository",
    );
    expectFileToSay(
      `${CHART}/templates/clickhouse-statefulset.yaml`,
      ".Values.clickhouse.image.repository",
    );
    expectFileToSay(
      `${CHART}/templates/valkey-statefulset.yaml`,
      "$valkey.image.repository",
    );
  });

  test("image.tag pins a release, as the chart's docs ask for production", () => {
    expectFileToSay(
      CHART_CONFIGURATION,
      "Docker image tag. Pin this in production",
    );
    expect(AirGappedSteps[0]!.settings).toEqual([
      "global.imageRegistry",
      "image.tag",
      "imagePullSecrets",
    ]);
  });

  test("what the step says to mirror later is off in a stock install, so the values above move every image it runs", () => {
    /*
     * PgBouncer, vLLM, ClamAV, the SIP Voice Gateway and the database
     * operators: each off until turned on.
     */
    expectFileToSay(CHART_VALUES, "pgbouncer:\n  enabled: false\n");
    expectFileToSay(CHART_VALUES, "vllm:\n  enabled: false\n");
    expectFileToSay(
      CHART_VALUES,
      "clamav:\n  # Run ClamAV in the cluster (a Deployment and a Service) and scan with it.\n  enabled: false\n",
    );
    expectFileToSay(CHART_VALUES, "sipVoiceGateway:\n  enabled: false\n");
    expectFileToSay(CHART_VALUES, "keda:\n  enabled: false\n");
    /*
     * The database operators' enabled is left unset (#12872): off, unless
     * highAvailability - false in a stock install - turns them on.
     */
    expectFileToSay(CHART_VALUES, "\nhighAvailability: false\n");
    expectFileToSay(
      CHART_VALUES,
      "postgresOperator:\n  cnpg:\n    # true or false decides. Deliberately NOT set here: unset, it is off, unless\n    # highAvailability (above) turns it on for a new install.",
    );
    expectFileToSay(
      CHART_VALUES,
      "clickhouseOperator:\n  altinity:\n    # true or false decides. Deliberately NOT set here: unset, it is off, unless\n    # highAvailability (top of this file) turns it on for a new install.",
    );
    // Once one is on, its image is named like any other: image.overrides.
    expectFileToSay(
      CHART_VALUES,
      "## clickhouseKeeper, valkey, pgbouncer, vllm, clamav, sipVoiceGateway, kubectl. Each is either a full",
    );
    expect(AirGappedSteps[0]!.description).toContain(
      "Anything you turn on later, such as PgBouncer, a database operator or the SIP Voice Gateway, needs its images mirrored too.",
    );
  });

  test("imagePullSecrets is documented as reaching every pod the chart defines", () => {
    expectFileToSay(
      CHART_CONFIGURATION,
      "| `imagePullSecrets`    | Pull secrets (a list of `name:` entries) for every pod the chart defines",
    );
  });
});

describe("step 2: bring in the signed chart", () => {
  test("every release signs the chart with OneUptime's key", () => {
    expectFileToSay(
      RELEASE_WORKFLOW,
      "helm package --sign --key 'key@oneuptime.com' --keyring ~/.gnupg/secring.gpg oneuptime ",
    );
  });

  test("the page's fingerprint and key are the ones the chart publishes", () => {
    expectFileToSay(
      `${CHART}/Chart.yaml`,
      `fingerprint: ${CHART_SIGNING_KEY_FINGERPRINT}`,
    );
    expectFileToSay(`${CHART}/Chart.yaml`, `url: ${CHART_SIGNING_KEY_URL}`);
  });

  test("the fingerprint is shown as GnuPG prints it, in two halves of five groups", () => {
    expect(fingerprintHalves(CHART_SIGNING_KEY_FINGERPRINT)).toEqual([
      "83F2 C1DD F58A 0524 64C4",
      "A172 9D87 E494 AC01 6697",
    ]);
    expect(fingerprintHalves("ABCDEFGH")).toEqual(["ABCD", "EFGH"]);
    expect(fingerprintHalves("ABCDEFGHIJKL")).toEqual(["ABCD EFGH", "IJKL"]);
  });

  test("the operators the chart can install are packed inside it", () => {
    const charts: Array<string> = fs.readdirSync(
      path.join(REPO_ROOT, CHART, "charts"),
    );

    for (const operator of [
      "keda-",
      "cloudnative-pg-",
      "altinity-clickhouse-operator-",
    ]) {
      expect([
        operator,
        charts.some((file: string): boolean => {
          return file.startsWith(operator) && file.endsWith(".tgz");
        }),
      ]).toEqual([operator, true]);
    }

    expect(AirGappedSteps[1]!.description).toContain(
      "KEDA, CloudNativePG and Altinity's ClickHouse operator",
    );
  });
});

describe("step 3: point the install inward", () => {
  test("updateCheck.disabled becomes DISABLE_UPDATE_CHECK, which the check obeys", () => {
    expectFileToSay(
      CHART_HELPERS,
      "- name: DISABLE_UPDATE_CHECK\n  value: {{ default false $.Values.updateCheck.disabled | squote }}",
    );
    // Read by the shared parser since #12876: true, in any case, turns it off.
    expectFileToSay(
      ENVIRONMENT_CONFIG,
      'parseBooleanEnvVar(\n  "DISABLE_UPDATE_CHECK",\n  false,\n);',
    );
    expectFileToSay(UPDATE_CHECK_JOB, "if (DisableUpdateCheck) {");
  });

  test("instanceCheckIn.disabled becomes DISABLE_INSTANCE_CHECK_IN, which the check-in obeys", () => {
    expectFileToSay(
      CHART_HELPERS,
      "- name: DISABLE_INSTANCE_CHECK_IN\n  value: {{ default false (($.Values.instanceCheckIn).disabled) | squote }}",
    );
    // Read by the shared parser since #12876: true, in any case, turns it off.
    expectFileToSay(
      ENVIRONMENT_CONFIG,
      'parseBooleanEnvVar(\n  "DISABLE_INSTANCE_CHECK_IN",\n  false,\n);',
    );
    expectFileToSay(CHECK_IN_JOB, "if (DisableInstanceCheckIn) {");
  });

  test("the probes' public fallback nameservers are the chart's default dnsConfig", () => {
    expectFileToSay(
      CHART_VALUES,
      '  nameservers:\n    - "8.8.8.8"\n    - "1.1.1.1"',
    );
    expectFileToSay(
      CHART_VALUES,
      "# Air-gapped clusters with no egress to public DNS: drop the `nameservers` list",
    );
    // Each probe uses the chart-wide dnsConfig unless it sets its own.
    expectFileToSay(
      `${CHART}/templates/probe.yaml`,
      "{{- else if $.Values.dnsConfig }}",
    );
  });
});

describe("step 3: probes and webhooks reach the private addresses an air-gapped network has", () => {
  const privateAccess: string = docsPagePath(
    "self-hosted/private-network-access",
  );

  test("a probe refuses private addresses until allowPrivateNetworkMonitors lets it", () => {
    // Website and API monitors - "websites and APIs" on the page - are the ones refused.
    expectFileToSay(
      privateAccess,
      "Five monitor types are affected: **API**, **Website**, **External Status Page**, **Custom JavaScript Code** and **Synthetic**. On a stock probe they can reach public HTTP(S) targets, but refuse private address space.",
    );
    expectFileToSay(
      CHART_CONFIGURATION,
      "| `probes.<key>.allowPrivateNetworkMonitors`        | Let API, Website, External Status Page, Custom JavaScript Code and Synthetic monitors on this probe reach private network addresses",
    );
    expectFileToSay(
      `${CHART}/templates/probe.yaml`,
      "- name: PROBE_ALLOW_PRIVATE_NETWORK_MONITORS\n              value: {{ default false $val.allowPrivateNetworkMonitors | squote }}",
    );
    expect(capability("monitoring")).toContain("websites and APIs");
  });

  test("webhooks, workflows and Mattermost refuse private addresses until webhooks.allowPrivateNetwork lets them", () => {
    expectFileToSay(
      privateAccess,
      "| Workflows, project webhooks, on-call user webhooks | The **API server**'s environment | Private addresses refused |",
    );
    expectFileToSay(
      CHART_HELPERS,
      '- name: ALLOW_PRIVATE_NETWORK_WEBHOOKS\n  value: {{ ternary "true" "false" (default false (($.Values.webhooks).allowPrivateNetwork)) | quote }}',
    );
    expect(capability("notifications")).toContain("webhooks to your own tools");
  });

  test("the mail server, identity provider and AI model need no switch: those connections allow private addresses already", () => {
    expectFileToSay(
      privateAccess,
      "| Data sources, LLM providers, SMTP servers, OIDC discovery and other connections | The **API server**'s environment | Private addresses allowed |",
    );
  });

  test("the step names both switches, and the values set them", () => {
    expect(AirGappedSteps[2]!.settings).toEqual([
      "updateCheck.disabled",
      "instanceCheckIn.disabled",
      "dnsConfig.nameservers",
      "probes.one.allowPrivateNetworkMonitors",
      "webhooks.allowPrivateNetwork",
    ]);
    expect(AIR_GAPPED_VALUES_YAML).toContain(
      "probes:\n  one:\n    allowPrivateNetworkMonitors: true",
    );
    expect(AIR_GAPPED_VALUES_YAML).toContain(
      "webhooks:\n  allowPrivateNetwork: true",
    );
  });
});

describe("step 4: license the Enterprise Edition offline", () => {
  const enterprise: string = docsPagePath("self-hosted/enterprise");

  test("the docs give offline activation its own steps, from the instance ID on the license page", () => {
    expectFileToSay(enterprise, "### Offline activation (air-gapped installs)");
    expectFileToSay(
      enterprise,
      "Sign in as a master admin, open **Admin Dashboard > Settings > License**, switch to offline activation and note the **instance ID**.",
    );
    expectFileToSay(
      enterprise,
      "The install verifies the token itself, against the OneUptime signing keys built into your release. It never contacts OneUptime.",
    );
    expectFileToSay(
      enterprise,
      "A token issued for one instance ID is refused by every other install",
    );
    expectFileToSay(
      enterprise,
      "To renew or add seats, activate a new token before the current one expires.",
    );
  });

  test("the releases trust a signing key, so a token can be verified offline", () => {
    if (!HAS_EE) {
      // Core runs without ee/ (Common Test and App Test remove it).
      return;
    }

    const keys: string = repoFile("ee/Server/License/TrustedLicenseKeys.ts");
    const productionList: string = keys.slice(
      keys.indexOf("PRODUCTION_TRUSTED_LICENSE_KEYS"),
      keys.indexOf("let trustedLicenseKeysForTests"),
    );

    expectTextToSay("the production key list", productionList, "kid:");
    expectTextToSay(
      "the production key list",
      productionList,
      "-----BEGIN PUBLIC KEY-----",
    );
  });

  test("an install activated offline never reports to OneUptime", () => {
    if (!HAS_EE) {
      return;
    }

    expectFileToSay(
      "ee/Server/License/Jobs/ReportUserCount.ts",
      "if (LicenseInputsUtil.isOfflineActivated(inputs)) {",
    );
  });
});

describe("upgrades", () => {
  test("the chart migrates the database in a Job of its own, one major version at a time", () => {
    const upgrading: string = docsPagePath("installation/upgrading");

    expectFileToSay(
      upgrading,
      "The chart runs the database migrations in a Job of its own before the new pods serve traffic.",
    );
    expectFileToSay(upgrading, "**Upgrade one major version at a time**");
    expect(repoPathExists(`${CHART}/templates/migrate-job.yaml`)).toBe(true);
    expect(AirGappedUpgradeNote).toContain(
      "The chart runs the database migrations in a Job of its own, inside your cluster.",
    );
    expect(faqAnswer("How do upgrades work?")).toContain(
      "Upgrade one major version at a time.",
    );
  });
});

describe("what runs inside the network", () => {
  test("every monitor the page names is a monitor type OneUptime has", () => {
    expect([
      MonitorType.Website,
      MonitorType.API,
      MonitorType.Ping,
      MonitorType.Port,
      MonitorType.DNS,
      MonitorType.SSLCertificate,
      MonitorType.NetworkDevice,
      MonitorType.SQLQuery,
      MonitorType.SyntheticMonitor,
    ]).toEqual([
      "Website",
      "API",
      "Ping",
      "Port",
      "DNS",
      "SSL Certificate",
      "Network Device",
      "SQL Query",
      "Synthetic Monitor",
    ]);
    expect(capability("monitoring")).toContain(
      "websites and APIs, ping, ports, DNS, SSL certificates, network devices over SNMP, SQL databases, and synthetic browser tests",
    );
  });

  test("the probe image carries Chromium and Firefox for synthetic tests", () => {
    expectFileToSay(
      "packages/Probe/Dockerfile.tpl",
      "npx playwright install --with-deps chromium firefox",
    );
    expect(capability("monitoring")).toContain(
      "in the Chromium and Firefox the probe image carries",
    );
  });

  test("a status page's custom domain takes an uploaded certificate", () => {
    expectFileToSay(
      docsPagePath("status-pages/branding-and-domains"),
      "switch **Upload Custom Certificate** on",
    );
  });

  test("telemetry comes in over OpenTelemetry on HTTP and gRPC, Fluentd and Fluent Bit, syslog and agents", () => {
    expectFileToSay(
      CHART_VALUES,
      "# metrics / logs / profiles (HTTP + gRPC), Fluentd logs, Syslog logs, and",
    );
    expectFileToSay(
      docsPagePath("self-hosted/architecture"),
      'Senders["Telemetry senders:<br/>OpenTelemetry,<br/>Fluent Bit,<br/>syslog, agents"]',
    );
    expect(capability("telemetry")).toContain(
      "OpenTelemetry over HTTP and gRPC,",
    );
  });

  test("gRPC needs no certificate: OTLP over gRPC comes in without TLS on port 4317, on Docker Compose and Kubernetes (#12977)", () => {
    expectFileToSay(
      docsPagePath("installation/docker-compose"),
      "The ingress takes OTLP over gRPC without TLS on port 4317 of the server, the OpenTelemetry default",
    );
    expectFileToSay(
      docsPagePath("telemetry/open-telemetry"),
      "A self-hosted installation takes OTLP/gRPC over TLS on port 443 when it serves HTTPS itself, and without TLS on port 4317, the OpenTelemetry default",
    );
    expectFileToSay(CHART_VALUES, "# OTLP over gRPC without TLS (#12977)");
  });

  test("Mattermost and IRC are workflow steps, and webhooks reach private addresses when allowed", () => {
    const components: string =
      "packages/Common/Server/Types/Workflow/Components";

    expect(
      repoPathExists(`${components}/Mattermost/SendMessageToChannel.ts`),
    ).toBe(true);
    expect(repoPathExists(`${components}/IRC/SendMessageToChannel.ts`)).toBe(
      true,
    );

    const privateAccess: string = docsPagePath(
      "self-hosted/private-network-access",
    );

    expectFileToSay(privateAccess, "The workflow **Mattermost** component");
    expectFileToSay(privateAccess, "On-call **user webhooks**");
    expectFileToSay(privateAccess, "`webhooks.allowPrivateNetwork`");
    expectFileToSay(
      CHART_CONFIGURATION,
      "| `webhooks.allowPrivateNetwork`            | Let workflows, project webhooks, on-call user webhooks and the status page webhook subscribers your team adds reach private ranges.",
    );
  });

  test("single sign-on is in every edition", () => {
    expectFileToSay(
      docsPagePath("self-hosted/enterprise"),
      "**Single sign-on is in every edition.**",
    );
    expect(capability("sign-in")).toContain("in every edition");
  });

  test("browser assets are served by the install, and a guard keeps CDNs out", () => {
    expectFileToSay(
      "packages/Common/Server/Utils/VendorAssets.ts",
      'export const VendorAssetsRoute: string = "/oneuptime-assets";',
    );
    expect(
      repoPathExists(
        "packages/Common/Tests/Server/Utils/OfflineAssetHygiene.test.ts",
      ),
    ).toBe(true);
  });

  test("emails carry OneUptime's logo inside them", () => {
    expect(
      repoPathExists(
        "packages/Common/Server/Static/Brand/oneuptime-email-logo.png",
      ),
    ).toBe(true);
    expectFileToSay(
      "Docs/notifications/README.md",
      "## Emails load nothing from outside the installation",
    );
    expectFileToSay(
      docsPagePath("self-hosted/architecture"),
      "OneUptime's logo travels inside every email it sends, so it shows even on a network without internet access",
    );
  });

  test("the docs and the API reference are served by the install itself", () => {
    const nginx: string = repoFile("packages/Nginx/default.conf.template");

    for (const location of ["location /docs {", "location /reference {"]) {
      const start: number = nginx.indexOf(location);

      expect([location, start > -1]).toEqual([location, true]);

      const block: string = nginx.slice(start, nginx.indexOf("\n    }", start));

      expectTextToSay(location, block, "proxy_pass ${BACKEND_APP_TARGET};");
    }
  });
});

describe("what reaches out, and how it is stopped", () => {
  test("the update check asks api.github.com, once a day, and fails quietly without a route", () => {
    const defaultUrl: string =
      "https://api.github.com/repos/OneUptime/oneuptime/releases/latest";

    expectFileToSay(ENVIRONMENT_CONFIG, `"${defaultUrl}"`);
    expect(new URL(defaultUrl).host).toBe(
      plainText(connection("update-check").destination),
    );
    expectFileToSay(
      UPDATE_CHECK_JOB,
      "schedule: IsDevelopment ? EVERY_THREE_HOURS : EVERY_DAY",
    );
    expectFileToSay(
      UPDATE_CHECK_JOB,
      "Air-gapped installations have no route to api.github.com.",
    );
    expectFileToSay(
      CHART_VALUES,
      "# Set disabled to true to make no outbound call at all, or point url at an\n# internal mirror",
    );
  });

  test("the daily check-in tells oneuptime.com the install's address and version, once a day, and fails quietly without a route", () => {
    const address: string =
      "https://oneuptime.com/api/open-source-deployment/check-in";

    expectFileToSay(CHECK_IN_URL, `"${address}"`);
    expectFileToSay(
      CHECK_IN_JOB,
      "url: URL.fromString(INSTANCE_CHECK_IN_URL),",
    );
    expect(new URL(address).host).toBe(
      plainText(connection("instance-check-in").destination),
    );
    expectFileToSay(CHECK_IN_JOB, "schedule: EVERY_DAY,");
    // The address and version, and nothing about anyone.
    expectFileToSay(
      CHECK_IN_JOB,
      "data: {\n        instanceUrl: instanceUrl,\n        oneuptimeVersion: AppVersion,\n      },",
    );
    expect(connection("instance-check-in").when).toContain(
      "its address and version, and nothing about anyone",
    );
    expectFileToSay(
      CHECK_IN_JOB,
      "Air-gapped installations have no route to oneuptime.com.",
    );
    expect(connection("instance-check-in").inside).toContain(
      "`instanceCheckIn.disabled: true`",
    );
    expectFileToSay(
      CHART_VALUES,
      "# Set disabled to true to make no call at all. The sign-up form then no longer\n# offers release emails from oneuptime.com either, so nothing reports to it.\ninstanceCheckIn:",
    );
  });

  test("signing up with release emails ticked tells oneuptime.com what the page says, and the box starts ticked", () => {
    const signUp: string = repoFile(SIGN_UP_API);
    const address: string =
      "https://oneuptime.com/api/open-source-deployment/register";
    const call: number = signUp.indexOf(`"${address}"`);

    expect(call).toBeGreaterThan(-1);
    expect(new URL(address).host).toBe(
      plainText(connection("release-emails").destination),
    );

    const request: string = signUp.slice(
      signUp.lastIndexOf("if (", call),
      signUp.indexOf("});", call),
    );

    expectTextToSay(
      "the sign-up's call",
      request,
      'miscDataProps["notifySelfHosted"] === true',
    );
    for (const field of [
      "email:",
      "name:",
      "companyName:",
      "companyPhoneNumber:",
      "oneuptimeVersion: AppVersion",
      "instanceUrl: instanceUrl",
    ]) {
      expectTextToSay("the sign-up's call", request, field);
    }

    // Sent and not awaited: a failure is logged and the sign-up goes on.
    expectTextToSay(
      "the sign-up's call",
      signUp.slice(call, call + 1200),
      ".catch((err: Error) => {",
    );

    const register: string = repoFile(REGISTER_PAGE);
    const field: string = register.slice(
      register.indexOf('overrideFieldKey: "notifySelfHosted"'),
      register.indexOf('dataTestId: "notifySelfHosted"'),
    );

    expectTextToSay("the sign-up form's checkbox", field, "defaultValue: true");

    const label: string = JSON.parse(
      repoFile("packages/App/FeatureSet/Accounts/src/Locales/en.json"),
    ).register.notifySelfHosted;

    expect(connection("release-emails").when).toContain(`“${label}” ticked`);
  });

  test("the daily check-in's switch stops the release emails too: no box on the form, nothing sent", () => {
    const signUp: string = repoFile(SIGN_UP_API);
    const condition: string = signUp.slice(
      signUp.lastIndexOf(
        "if (",
        signUp.indexOf(
          '"https://oneuptime.com/api/open-source-deployment/register"',
        ),
      ),
      signUp.indexOf('miscDataProps["notifySelfHosted"] === true'),
    );

    expectTextToSay(
      "the sign-up's call",
      condition,
      "!DisableInstanceCheckIn &&",
    );
    expectFileToSay(
      REGISTER_PAGE,
      "if (!BILLING_ENABLED && !DISABLE_INSTANCE_CHECK_IN) {",
    );
    /*
     * The form reads it in the browser, from the page's own configuration,
     * so the server hands it to the frontends.
     */
    expectFileToSay(
      UI_CONFIG,
      'export const DISABLE_INSTANCE_CHECK_IN: boolean =\n  env("DISABLE_INSTANCE_CHECK_IN") === "true";',
    );
    const environmentConfig: string = repoFile(ENVIRONMENT_CONFIG);
    const listStart: number = environmentConfig.indexOf(
      "const FRONTEND_ENV_ALLOW_LIST: Array<string> = [",
    );

    expect(listStart).toBeGreaterThanOrEqual(0);
    expectTextToSay(
      "the frontends' allow list",
      environmentConfig.slice(
        listStart,
        environmentConfig.indexOf("\n];", listStart),
      ),
      '\n  "DISABLE_INSTANCE_CHECK_IN",\n',
    );
    expect(connection("release-emails").inside).toContain(
      "Set `instanceCheckIn.disabled: true`, and the form no longer offers it and nothing is sent.",
    );
  });

  test("the Enterprise license server is oneuptime.com, and an offline token never needs it", () => {
    expectFileToSay(
      ENVIRONMENT_CONFIG,
      'export const DEFAULT_ENTERPRISE_LICENSE_SERVER_URL: string =\n  "https://oneuptime.com";',
    );
    expect(plainText(connection("enterprise-license").destination)).toBe(
      "oneuptime.com",
    );
    expectFileToSay(
      docsPagePath("self-hosted/enterprise"),
      "The Community Edition sends none of this, and neither does an install activated offline.",
    );
  });

  test("a license activated online syncs once a day after that", () => {
    expect(connection("enterprise-license").when).toBe(
      "Activating a license key online, and a license sync once a day after that.",
    );
    expectFileToSay(
      docsPagePath("self-hosted/enterprise"),
      "From then on it keeps the license current with a daily sync.",
    );

    if (!HAS_EE) {
      // Core runs without ee/ (Common Test and App Test remove it).
      return;
    }

    expectFileToSay(
      "ee/Server/License/Jobs/ReportUserCount.ts",
      "schedule: IsDevelopment ? EVERY_FIVE_MINUTE : EVERY_DAY,",
    );
  });

  test("certificates come from Let's Encrypt only when the install orders them", () => {
    expectFileToSay(
      CHART_VALUES,
      "# Automatically provision a Let's Encrypt certificate for the primary host when set to true.",
    );
    expectFileToSay(CHART_VALUES, "ssl:\n  # Automatically provision");
    expectFileToSay(CHART_VALUES, "  provision: false");
  });

  test("SMS and calls go through Twilio or a gateway on the customer's network, and mobile push through the relay or Expo", () => {
    expect(CALL_AND_SMS_PROVIDERS).toEqual([
      CallAndSmsProvider.Twilio,
      CallAndSmsProvider.Gateway,
    ]);
    expect(DEFAULT_CALL_AND_SMS_PROVIDER).toBe(CallAndSmsProvider.Twilio);

    const gateway: string = docsPagePath("self-hosted/sms-and-call-gateway");

    expectFileToSay(
      gateway,
      "OneUptime can send its SMS and calls through a gateway you run, instead of Twilio.",
    );
    expectFileToSay(
      gateway,
      "enter the **Gateway URL**. It can be on your private network.",
    );
    expect(connection("paging").inside).toContain(
      "Send SMS and calls through a gateway you run on your network.",
    );
    // In the core, so every edition has it: nothing under ee/ sends through it.
    expect(
      repoPathExists(
        "packages/App/FeatureSet/Notification/Services/CallAndSmsGatewayService.ts",
      ),
    ).toBe(true);

    expectFileToSay(
      ENVIRONMENT_CONFIG,
      '"https://oneuptime.com/api/notification/push-relay/send"',
    );

    const push: string = docsPagePath("self-hosted/push-notifications");

    expectFileToSay(push, "`https://exp.host/--/api/v2/push/send`");
    expectFileToSay(
      push,
      "A server with no access to its relay or external push services cannot deliver these notifications.",
    );
  });

  test("the hosted AI providers the page names are provider types", () => {
    expect(LlmType.OpenAI).toBe("OpenAI");
    expect(LlmType.Anthropic).toBe("Anthropic");
  });

  /*
   * #9163: the chart's own ClamAV, off by default, downloads its signatures
   * with freshclam once it is turned on - a connection out that the page
   * and the docs did not list. The chart cannot point it at a mirror (#9580:
   * the day it can, the checks below fail - change the row's "inside" and
   * the docs with it), so inside a gap the way is a clamd of your own, at
   * clamav.host.
   */
  test("ClamAV defaults to database.clamav.net when enabled, and supports privateMirror, disableFreshclam, existingSignaturesPvc, or clamav.host inside an air gap", () => {
    const template: string = repoFile(CLAMAV_TEMPLATE);
    const rendered: string = template.slice(template.indexOf("*/}}"));
    const row: AirGappedConnection = connection("malware-signatures");

    // Off by default: no ClamAV runs, so nothing reaches out until it is on.
    expect(row.onByDefault).toBe(false);
    expectFileToSay(
      CHART_VALUES,
      "clamav:\n  # Run ClamAV in the cluster (a Deployment and a Service) and scan with it.\n  enabled: false\n",
    );
    expectTextToSay(
      CLAMAV_TEMPLATE,
      template,
      "{{- if .Values.clamav.enabled }}",
    );
    expect(row.when).toContain("`clamav.enabled: true`");

    /*
     * ClamAV's own image defaults to database.clamav.net into an emptyDir,
     * unless air-gapped settings redirect freshclam to a private mirror or
     * disable it with preloaded signatures.
     */
    expectFileToSay(
      CHART_VALUES,
      '  image:\n    repository: clamav/clamav\n    tag: "1.4"\n',
    );
    expectTextToSay(
      CLAMAV_TEMPLATE,
      template,
      "(freshclam), from database.clamav.net",
    );
    expectTextToSay(CLAMAV_TEMPLATE, rendered, "emptyDir: {}");
    expectTextToSay(CLAMAV_TEMPLATE, rendered, "PrivateMirror %s");
    expectTextToSay(CLAMAV_TEMPLATE, rendered, "ScriptedUpdates no");
    expectTextToSay(CLAMAV_TEMPLATE, rendered, "CLAMAV_NO_FRESHCLAMD");
    expectTextToSay(CLAMAV_TEMPLATE, rendered, "CURL_CA_BUNDLE");
    expectTextToSay(CLAMAV_TEMPLATE, rendered, "SSL_CERT_FILE");
    expect(plainText(row.destination)).toBe("database.clamav.net");
    expect(row.when).toContain(
      "downloads its signatures as it starts, and keeps them up to date.",
    );

    expectFileToSay(CHART_VALUES, '  privateMirror: ""\n');
    expectFileToSay(CHART_VALUES, "  disableFreshclam: false\n");
    expectFileToSay(CHART_VALUES, '  existingSignaturesPvc: ""\n');
    expect(row.inside).toContain("`clamav.privateMirror`");
    expect(row.inside).toContain("`clamav.disableFreshclam: true`");
    expect(row.inside).toContain("`clamav.existingSignaturesPvc`");

    // Or: a clamd of your own, at clamav.host, where the app then scans.
    expectFileToSay(
      CHART_VALUES,
      '  # Or scan with a ClamAV daemon (clamd) of your own: its address. Used only\n  # while enabled is false; empty scans nothing.\n  host: ""\n',
    );
    expectFileToSay(
      CHART_HELPERS,
      '- name: CLAMAV_HOST\n  value: {{ ternary (printf "%s-clamav" $.Release.Name) (default "" ($.Values.clamav).host) (($.Values.clamav).enabled | default false) | quote }}',
    );
    expect(row.inside).toContain(
      "run a ClamAV daemon of your own and set `clamav.host` to its address.",
    );

    // The docs say the same, and so does the page where ClamAV is turned on.
    expectFileToSay(
      docsPagePath("self-hosted/architecture"),
      "| ClamAV's signature updates, from `database.clamav.net` |",
    );
    expectFileToSay(
      docsPagePath("installation/air-gapped"),
      "| Malware scanning | With `clamav.enabled`, the chart's ClamAV downloads its signatures from `database.clamav.net` when it starts, and keeps them up to date. | Point `clamav.privateMirror` at an internal CVD signature mirror",
    );
    expectFileToSay(
      docsPagePath("forms/sharing-and-security"),
      "The ClamAV bundled with OneUptime downloads its signatures from `database.clamav.net` when it starts, and keeps them up to date: a connection out of your network.",
    );
  });

  test("the docs the page links for connections out name the same four, with the same settings", () => {
    /*
     * The note under the table sends readers to this docs section, which the
     * install serves too. It says what the page says: four connections
     * unless a setting stops them, and everything else only once set up.
     */
    const architecture: string = docsPagePath("self-hosted/architecture");

    expect(AirGappedDocs.connectionsOut).toBe(
      "/docs/self-hosted/architecture#connections-out-of-your-network",
    );
    expectFileToSay(architecture, "## Connections out of your network");
    expectFileToSay(
      architecture,
      "Four connections are made unless you change a setting:",
    );
    // The update check, and the two settings that turn it off.
    expectFileToSay(architecture, "GitHub's API (`api.github.com`)");
    expectFileToSay(
      architecture,
      "`updateCheck.disabled: true` in the Helm chart",
    );
    expectFileToSay(
      architecture,
      "`DISABLE_UPDATE_CHECK=true` in `config.env` on Docker Compose",
    );
    // The daily check-in, and the two settings that turn it off.
    expectFileToSay(
      architecture,
      "the app tells `oneuptime.com` your install's address and the version it runs",
    );
    expectFileToSay(
      architecture,
      "`instanceCheckIn.disabled: true` in the Helm chart",
    );
    expectFileToSay(
      architecture,
      "`DISABLE_INSTANCE_CHECK_IN=true` in `config.env` on Docker Compose",
    );
    // The release emails a sign-up asks for.
    expectFileToSay(
      architecture,
      "to `oneuptime.com`. Untick it on a network without internet access.",
    );
    // The probes' fallback resolvers.
    expectFileToSay(architecture, "`8.8.8.8` and `1.1.1.1`");
    expectFileToSay(architecture, "Set `dnsConfig.nameservers` to `[]`");
    expectFileToSay(
      architecture,
      "Everything else reaches out only when you turn it on",
    );
    expectFileNotToSay(
      architecture,
      "The app reaches out only for what you turn on.",
    );
  });

  test("exactly four connections are marked as made by default", () => {
    expect(
      AirGappedConnections.filter((entry: AirGappedConnection): boolean => {
        return entry.onByDefault;
      }).map((entry: AirGappedConnection): string => {
        return entry.key;
      }),
    ).toEqual([
      "update-check",
      "instance-check-in",
      "release-emails",
      "probe-dns",
    ]);
  });

  test("every outbound default the server config names is on the page", () => {
    /*
     * The addresses the server reaches unless a setting says otherwise. A new
     * one is a new connection out of every self-hosted install: put it on the
     * page (Utils/AirGapped.ts, AirGappedConnections), with what to do inside
     * an air gap, and add it here. Links into the docs are not calls.
     */
    const pageRowForAddress: Record<string, string> = {
      "api.github.com": "update-check",
      "oneuptime.com/api/notification/push-relay": "paging",
      "oneuptime.com": "enterprise-license",
    };
    const addresses: Array<string> = Array.from(
      repoFile(ENVIRONMENT_CONFIG).matchAll(QUOTED_HTTPS_ADDRESS),
      (match: RegExpMatchArray): string => {
        return match[1]!;
      },
    );

    expect(addresses.length).toBeGreaterThan(3);

    for (const address of addresses) {
      const url: URL = new URL(address);

      if (url.host === "oneuptime.com" && url.pathname.startsWith("/docs/")) {
        continue;
      }

      const key: string = url.pathname.startsWith(
        "/api/notification/push-relay",
      )
        ? `${url.host}/api/notification/push-relay`
        : url.host;
      const row: string | undefined = pageRowForAddress[key];

      expect([address, typeof row]).toEqual([address, "string"]);
      connection(row!);
    }
  });
});

/*
 * THE PAGE'S TABLE AND THE DOCS' LISTS NAME THE SAME CONNECTIONS (#9163).
 *
 * The page sends readers to the docs for each connection's addresses
 * (AirGappedDocs.connectionsOut, the architecture page's "Connections out of
 * your network"), and the air-gapped installation guide says what still
 * reaches out from inside the gap. ClamAV's signature downloads were in none
 * of the three, and Let's Encrypt was on the page and in the guide but not
 * in the docs' list. Each row of the page is found in both docs by the words
 * below; each connection the docs' tables list is a row of the page, or is
 * listed with the reason the page leaves it out. A new row anywhere fails
 * here until the other two say it too, or the reason is written down.
 */
const ARCHITECTURE_PAGE: string = docsPagePath("self-hosted/architecture");
const INSTALLATION_GUIDE: string = docsPagePath("installation/air-gapped");

interface ConnectionInDocs {
  // How the architecture page's "Connections out of your network" names it.
  architecture: string;
  // How the installation guide names it.
  guide: string;
}

const CONNECTIONS_IN_DOCS: Record<string, ConnectionInDocs> = {
  "update-check": {
    architecture: "GitHub's API (`api.github.com`)",
    guide: "| `updateCheck.disabled` |",
  },
  "instance-check-in": {
    architecture:
      "the app tells `oneuptime.com` your install's address and the version it runs",
    guide: "| `instanceCheckIn.disabled` |",
  },
  "release-emails": {
    architecture:
      "Signing up with “Notify me about security patches and new releases” ticked",
    guide: "the sign-up form's offer of release emails",
  },
  "probe-dns": {
    architecture: "`8.8.8.8` and `1.1.1.1`",
    guide: "| `dnsConfig.nameservers` |",
  },
  "enterprise-license": {
    architecture:
      "| `oneuptime.com` | Activating an Enterprise license online |",
    guide: "activates with a signed license token instead of a license key",
  },
  certificates: {
    architecture: "| Let's Encrypt |",
    guide: "| Certificates |",
  },
  "malware-signatures": {
    architecture: "| ClamAV's signature updates, from `database.clamav.net` |",
    guide: "| Malware scanning |",
  },
  paging: {
    architecture: "| Twilio |",
    guide: "| Mobile app push |",
  },
  chat: {
    architecture: "| Slack and Microsoft Teams |",
    guide: "Slack and Microsoft Teams",
  },
  "hosted-ai": {
    architecture: "| An LLM provider,",
    guide: "hosted AI models",
  },
};

/*
 * The page's row (or rows) a table row of the docs is, or why the page has
 * none.
 */
type DocsRowOnPage = string | Array<string> | { leftOut: string };

// The page's rows a docs row names, none for one the page leaves out.
function pageRowsOf(onPage: DocsRowOnPage): Array<string> {
  if (typeof onPage === "string") {
    return [onPage];
  }

  return Array.isArray(onPage) ? onPage : [];
}

const ARCHITECTURE_ROWS: Record<string, DocsRowOnPage> = {
  "Email (SMTP, or SendGrid's API)": {
    leftOut:
      "Email goes to the mail server you set up: the page says it works inside, through your own mail server (capabilities: notifications).",
  },
  Twilio: "paging",
  "OneUptime's push relay, or Expo": "paging",
  "Slack and Microsoft Teams": "chat",
  "An LLM provider, such as OpenAI, Anthropic, Microsoft Foundry, or a model you run yourself":
    "hosted-ai",
  "`oneuptime.com`": "enterprise-license",
  "Let's Encrypt": "certificates",
  "ClamAV's signature updates, from `database.clamav.net`":
    "malware-signatures",
  // #12784: off until a heartbeat URL is set, and sent only to it.
  "The heartbeat URL you set, such as an Incoming Request monitor's on OneUptime Cloud":
    {
      leftOut:
        "Sent only once you set a heartbeat URL, and only to that URL: inside a gap, a monitor inside your network.",
    },
};

const GUIDE_ROWS: Record<string, DocsRowOnPage> = {
  "Mobile app push": "paging",
  "DNSSEC checks of DNS monitors": {
    leftOut:
      "A check a DNS monitor makes, which a monitor given your own DNS server never makes: the guide says how.",
  },
  "Domain monitors": {
    leftOut:
      "Registration data lives only outside the gap; the page names the monitors that work inside, which leave these out.",
  },
  "MCP sign-in": {
    leftOut:
      "Only an MCP client that names its metadata by an address; one setting stops it, which the guide gives.",
  },
  Certificates: "certificates",
  "Malware scanning": "malware-signatures",
  // Email goes to your own mail server, as on the page; SMS and calls, chat, AI.
  Integrations: ["paging", "chat", "hosted-ai"],
};

describe("the page's table and the docs' lists name the same connections", () => {
  const architecture: string = sectionOf(
    ARCHITECTURE_PAGE,
    "## Connections out of your network",
  );
  const valuesTable: string = sectionOf(
    INSTALLATION_GUIDE,
    "## Install from your registry",
  );
  const stillReachesOut: string = sectionOf(
    INSTALLATION_GUIDE,
    "## What still reaches out",
  );
  const licenseOffline: string = sectionOf(
    INSTALLATION_GUIDE,
    "## License the Enterprise Edition offline",
  );

  test("the words below name every row of the page, and only those", () => {
    expect(Object.keys(CONNECTIONS_IN_DOCS).sort()).toEqual(
      AirGappedConnections.map((entry: AirGappedConnection): string => {
        return entry.key;
      }).sort(),
    );
  });

  test("every connection on the page is in the docs' list of connections out", () => {
    expect(AirGappedDocs.connectionsOut).toBe(
      "/docs/self-hosted/architecture#connections-out-of-your-network",
    );

    for (const entry of AirGappedConnections) {
      const words: string = CONNECTIONS_IN_DOCS[entry.key]!.architecture;

      expect([entry.key, words, architecture.includes(words)]).toEqual([
        entry.key,
        words,
        true,
      ]);
    }
  });

  test("every connection on the page is in the installation guide: turned off by its values, or still reaching out", () => {
    for (const entry of AirGappedConnections) {
      const words: string = CONNECTIONS_IN_DOCS[entry.key]!.guide;
      // Made by default: the guide's values turn it off. Else it is set up later.
      const section: string = entry.onByDefault
        ? valuesTable
        : entry.key === "enterprise-license"
          ? licenseOffline
          : stillReachesOut;

      expect([entry.key, words, section.includes(words)]).toEqual([
        entry.key,
        words,
        true,
      ]);
    }
  });

  test("every row of the docs' table of connections out is a row of the page, or says why not", () => {
    const rows: Array<string> = firstCells(
      architecture.slice(architecture.indexOf("| Outbound connection |")),
    );

    expect(rows).toEqual(Object.keys(ARCHITECTURE_ROWS));

    for (const onPage of Object.values(ARCHITECTURE_ROWS)) {
      for (const key of pageRowsOf(onPage)) {
        connection(key);
      }
    }

    // The row the page leaves out: email, which the page sends inside.
    expect(capability("notifications")).toContain(
      "Email through your own mail server",
    );
  });

  test("every row the guide says still reaches out is a row of the page, or says why not", () => {
    const rows: Array<string> = firstCells(stillReachesOut);

    expect(rows).toEqual(Object.keys(GUIDE_ROWS));

    for (const onPage of Object.values(GUIDE_ROWS)) {
      for (const key of pageRowsOf(onPage)) {
        connection(key);
      }
    }

    // The integrations row: email inside, SMS and calls, chat and hosted AI.
    const integrations: string =
      stillReachesOut.split("\n").find((line: string): boolean => {
        return line.startsWith("| Integrations |");
      }) || "";

    expect(integrations).toContain(
      "Email, SMS and calls, Slack and Microsoft Teams, hosted AI models: each only once you set it up.",
    );
    expect(integrations).toContain("Use your own mail server");

    // What the guide gives for the rows the page leaves out.
    expect(stillReachesOut).toContain(
      "Give each DNS monitor your own DNS server.",
    );
    expect(stillReachesOut).toContain("Leave domain monitors out.");
    expect(stillReachesOut).toContain(
      "Set `mcpOAuth.disableClientIdMetadataDocuments: true`.",
    );
  });
});

describe("AI on a model the customer runs", () => {
  const llmProviders: string = docsPagePath("ai/llm-provider");

  test("Ollama and any OpenAI-compatible server are provider types", () => {
    expect(LlmType.Ollama).toBe("Ollama");
    expect(LlmType.OpenAICompatible).toBe("OpenAICompatible");
    expect(
      AirGappedAiOptions.map((option: { key: string }): string => {
        return option.key;
      }),
    ).toEqual(["ollama", "openai-compatible", "no-ai"]);
  });

  test("the OpenAI-compatible servers the page names are the ones the docs name", () => {
    expectFileToSay(
      llmProviders,
      "Any OpenAI-compatible server: vLLM, LocalAI, LM Studio and others",
    );
  });

  test("the provider settings shown are the docs' own Ollama example, and the server reads them", () => {
    for (const line of AIR_GAPPED_LLM_PROVIDER_ENV.split("\n")) {
      expectFileToSay(llmProviders, line);
    }

    expectFileToSay(
      "packages/App/FeatureSet/Workers/StartupMigrations/SeedGlobalLlmProviderFromEnv.ts",
      'process.env["GLOBAL_LLM_PROVIDER_TYPE"]',
    );
  });

  test("a global provider can be added in the Admin Dashboard, and every project uses it", () => {
    expectFileToSay(
      llmProviders,
      "in the Admin Dashboard under **Settings → Global LLM Providers**",
    );
    expectFileToSay(
      llmProviders,
      "AI features use the project's default provider. A project with no default provider uses the global provider",
    );
    expect(AirGappedAiSetup).toContain("Settings > Global LLM Providers");
  });

  test("with no provider, no AI feature runs", () => {
    expectFileToSay(
      llmProviders,
      "Nothing runs, and<br/>the AI pages say<br/>a provider is missing",
    );
  });

  test("the safety line is the governed claim, word for word", () => {
    expect(getClaim("encryption-secrets-redaction")!.statement).toContain(
      AirGappedAiSafety,
    );
  });
});

describe("compliance and data residency", () => {
  test("no monitoring data, telemetry or logs leave the install", () => {
    expectFileToSay(
      docsPagePath("self-hosted/enterprise"),
      "No monitoring data, telemetry, logs or configuration leave the install.",
    );
    expect(compliancePoint("residency")).toContain(
      "No monitoring data, telemetry or logs leave the install.",
    );
  });

  test("the keys line is the governed claim, word for word", () => {
    expect(compliancePoint("keys")).toBe(
      getClaim("encryption-self-hosted")!.statement,
    );
  });

  test("the accreditation line says what the claims matrix says about scope", () => {
    const iso: Claim = getClaim("compliance-iso-27001")!;
    const fedramp: Claim = getClaim("compliance-fedramp")!;
    const questionnaires: Claim = getClaim("contract-security-review")!;

    expect(iso.qualifier).toContain(
      "Certification covers OneUptime Cloud and the organisation that builds the platform, not a customer's self-hosted deployment.",
    );
    expect(fedramp.qualifier).toContain(
      "FedRAMP does not apply to self-hosted deployments, which fall under your own ATO.",
    );
    expect(questionnaires.statement).toContain(
      "We complete security questionnaires and share evidence",
    );
    expect(questionnaires.statement).toContain("under NDA");

    expect(compliancePoint("accreditation")).toContain(
      "OneUptime's certifications cover OneUptime Cloud and the company that builds it",
    );
    expect(compliancePoint("accreditation")).toContain(
      "we share evidence and complete security questionnaires under NDA",
    );
  });

  test("every release publishes CycloneDX SBOMs, and the images carry SPDX SBOMs and provenance", () => {
    expectFileToSay(RELEASE_WORKFLOW, "name: Generate CycloneDX SBOMs");
    expectFileToSay(RELEASE_WORKFLOW, "- name: Attach SBOMs to release");
    expectFileToSay(BUILD_IMAGES, "--sbom=true");
    expectFileToSay(BUILD_IMAGES, "--provenance=mode=max");
    expectFileToSay(BUILD_IMAGES, "The SBOM is SPDX 2.3.");
  });

  test("the page promises no certificate, customer count, percentage or authorization", () => {
    const text: string = JSON.stringify([
      AirGappedCapabilities,
      AirGappedCompliance,
      AirGappedFaqs,
      AirGappedConnections,
    ]);

    expect(text).not.toMatch(/\bcertified\b/i);
    expect(text).not.toMatch(/\d\s*%/);
    expect(text).not.toMatch(/\bcustomers\b/i);
    expect(text).not.toMatch(/FedRAMP/i);
  });
});

describe("step 1 carries a release across with the bundle script", () => {
  const SCRIPT: string = "HelmChart/AirGap/install.sh";

  test("every OneUptime serves air-gap.sh at /install/air-gapped, from HelmChart/AirGap", () => {
    expectFileToSay(
      "packages/Common/Types/InstallScripts/InstallScripts.ts",
      'AirGapped = "air-gapped",',
    );
    expectFileToSay(
      "packages/Common/Types/InstallScripts/InstallScripts.ts",
      'sourceDirectory: "HelmChart/AirGap",',
    );
    expectFileToSay(
      "packages/App/Dockerfile.tpl",
      "COPY ./HelmChart/AirGap/install.sh /usr/src/HelmChart/AirGap/install.sh",
    );
    expectFileToSay(
      docsPagePath("installation/air-gapped"),
      "curl -fsSL https://oneuptime.com/install/air-gapped -o air-gap.sh",
    );
  });

  test("save writes every image and the signed chart with checksums, and push checks them first and keeps names and tags", () => {
    expect(AirGappedSteps[0]!.description).toContain("`air-gap.sh save`");
    expect(AirGappedSteps[0]!.description).toContain("`air-gap.sh push`");
    expectFileToSay(SCRIPT, '--destination "$folder" --prov');
    expectFileToSay(SCRIPT, "done >SHA256SUMS");
    expectFileToSay(SCRIPT, "sha256_check SHA256SUMS) ||");
    expectFileToSay(
      SCRIPT,
      'destination="${REGISTRY}/$(without_registry "$reference")"',
    );
    // The script's own end-to-end tests, which the Ops job runs.
    expect(repoPathExists("Tests/Ops/AirGapBundleScript.test.js")).toBe(true);
    expect(AirGappedSteps[0]!.link!.href).toBe(AirGappedDocs.installation);
  });

  test("every image includes the kubectl Jobs', which render only against a cluster, and none is a floating tag", () => {
    /*
     * The hook that grows a data volume and the one-pass Job never show in
     * `helm template` (#12862). They run the image the cleanup CronJobs run,
     * so the script renders those alone, turned on, to list it.
     */
    expect(AirGappedSteps[0]!.description).toContain(
      "writes every image a release's chart runs",
    );
    expectFileToSay(SCRIPT, "--set cronJobs.cleanup.enabled=true \\");
    expectFileToSay(SCRIPT, "--show-only templates/cleanup-cron-job.yaml");
    // That image is the release's own Runner, pinned and signed with it.
    expectFileToSay(
      `${CHART}/charts/oneuptime-partials/templates/_kubectl.tpl`,
      '{{- include "oneuptime.image" (dict "Values" .Values "ServiceName" "runner") -}}',
    );
    expectFileToSay(
      `${CHART}/templates/storage-grow.yaml`,
      'image: {{ include "oneuptime.kubectlImage" . | quote }}',
    );
    // Held for every image the chart can run, and to a tag that is not latest.
    expect(repoPathExists("Tests/Ops/AirGapImagesComplete.test.js")).toBe(true);
    expect(repoPathExists(`${CHART}/tests/image-tags_test.yaml`)).toBe(true);
  });
});

describe("the evidence a security review gets", () => {
  function item(key: string): AirGappedEvidence {
    return AirGappedEvidenceItems.find((entry: AirGappedEvidence): boolean => {
      return entry.key === key;
    })!;
  }

  test("every image is signed with cosign, keyless, by the release workflow the verify command names", () => {
    expectFileToSay(RELEASE_WORKFLOW, "  sign-images:\n");
    /*
     * Pinned by commit: Tests/Ops/WorkflowActionRefs holds the pin to its
     * release (sigstore publishes no major tag, so `@v4` never resolved).
     */
    expectFileToSay(RELEASE_WORKFLOW, "uses: sigstore/cosign-installer@");
    expectFileToSay(RELEASE_WORKFLOW, "id-token: write");
    expectFileToSay(
      "Scripts/GHA/sign_docker_images.sh",
      'cosign sign --yes --recursive "${registry}/${image}@${digest}"',
    );
    expectFileToSay(
      "Scripts/GHA/sign_docker_images.sh",
      'TAG_PREFIXES=("" "enterprise-")',
    );
    expectFileToSay(
      "Scripts/GHA/sign_docker_images.sh",
      'REGISTRIES="docker.io/oneuptime ghcr.io/oneuptime"',
    );
    // The identity is release.yml on the release branch, the only branch it publishes from.
    expect(AIR_GAPPED_VERIFY_COMMAND).toContain(
      `https://github.com/OneUptime/oneuptime/${RELEASE_WORKFLOW}@refs/heads/release`,
    );
    expect(AIR_GAPPED_VERIFY_COMMAND).toContain(
      "--certificate-oidc-issuer https://token.actions.githubusercontent.com",
    );
    expectFileToSay(
      docsPagePath("self-hosted/supply-chain-security"),
      "--certificate-identity https://github.com/OneUptime/oneuptime/.github/workflows/release.yml@refs/heads/release",
    );
    expect(item("signed-images").description).toContain("Sigstore cosign");
  });

  test("the chart is signed with the key whose fingerprint the page prints", () => {
    expectFileToSay(
      RELEASE_WORKFLOW,
      "helm package --sign --key 'key@oneuptime.com'",
    );
    expectFileToSay(
      docsPagePath("self-hosted/supply-chain-security"),
      "`83F2 C1DD F58A 0524 64C4 A172 9D87 E494 AC01 6697`",
    );
    expect(item("signed-chart").description).toContain("`helm verify`");
  });

  test("each release attaches a Grype report for every image's SBOM, and a summary by severity", () => {
    expectFileToSay(RELEASE_WORKFLOW, "  scan-sbom-vulnerabilities:\n");
    expectFileToSay(
      RELEASE_WORKFLOW,
      "uses: anchore/scan-action/download-grype@v7",
    );
    expectFileToSay(
      RELEASE_WORKFLOW,
      "- name: Attach vulnerability reports to release",
    );
    expectFileToSay(
      "Scripts/GHA/scan_sbom_vulnerabilities.sh",
      'grype "sbom:${sbom}" --output json --quiet',
    );
    expectFileToSay(
      "Scripts/GHA/scan_sbom_vulnerabilities.sh",
      "vulnerability-summary.md",
    );
    expect(item("vulnerabilities").description).toContain("Grype");
  });

  test("the compliance card says what the release workflow does: signs, and attaches SBOMs and vulnerability reports", () => {
    const supplyChain: string = AirGappedCompliance.find(
      (point: AirGappedCompliancePoint): boolean => {
        return point.key === "supply-chain";
      },
    )!.description;

    expect(supplyChain).toContain("signs its images and its Helm chart");
    expect(supplyChain).toContain("a vulnerability report for each image");
  });

  test("the hardening guide and the NIST SP 800-53 mapping are docs pages that say what the page says", () => {
    expect(item("hardening").link.href).toBe(AirGappedDocs.hardening);
    expect(item("nist").link.href).toBe(AirGappedDocs.nist80053);
    expectFileToSay(
      docsPagePath("self-hosted/hardening"),
      "There is no DISA STIG for OneUptime.",
    );
    expectFileToSay(
      docsPagePath("self-hosted/hardening"),
      "OneUptime's images are not FIPS 140-validated builds.",
    );
    expectFileToSay(
      docsPagePath("self-hosted/nist-800-53"),
      "makes no claim of compliance or authorization",
    );
  });

  test("the FIPS and STIG answers say no plainly, as the docs do", () => {
    expect(faqAnswer("Is OneUptime FIPS 140 validated?")).toContain(
      "OneUptime's images are not FIPS 140-validated builds",
    );
    expect(faqAnswer("Is there a STIG for OneUptime?")).toContain(
      "There is no DISA STIG for OneUptime.",
    );
  });
});

describe("the questions buyers ask", () => {
  test("Docker Compose pulls every image from the registry IMAGE_REGISTRY names, and pulls them when it updates", () => {
    expectFileToSay(
      "docker-compose.yml",
      "image: ${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}oneuptime/app:${APP_TAG}",
    );
    expectFileToSay(
      "docker-compose.base.yml",
      "image: ${IMAGE_REGISTRY:+${IMAGE_REGISTRY}/}postgres:${POSTGRES_VERSION:-15}",
    );
    expectFileToSay("config.example.env", "\nIMAGE_REGISTRY=\n");

    const scripts: Record<string, string> = JSON.parse(
      repoFile("package.json"),
    ).scripts;

    // npm run update's Update.js pulls them, once the checkout has moved (#13109).
    expectTextToSay(
      "npm run update",
      scripts["update"]!,
      "node ./Scripts/Install/Update.js",
    );
    expectFileToSay("Scripts/Install/Update.js", "!pullImages({");
    expectFileToSay(
      "Scripts/Install/PullImages.js",
      '"docker",\n  "compose",\n  "pull",',
    );
    expect(scripts["start"]).not.toContain("docker compose pull");
    expect(faqAnswer("Can we run it with Docker Compose?")).toContain(
      "Set IMAGE_REGISTRY in config.env and Docker Compose pulls every image, the databases' too, from your own registry",
    );
  });

  test("a Docker Compose install takes each release across in a bundle, and npm run update takes the next one from it (#12978)", () => {
    expectFileToSay(
      "HelmChart/AirGap/install.sh",
      "air-gap.sh save   --version VERSION [--compose] [options]",
    );
    expectFileToSay(
      "HelmChart/AirGap/install.sh",
      "air-gap.sh load   --bundle FOLDER [--install FOLDER]",
    );
    expectFileToSay(
      "Scripts/Install/Update.js",
      "environment.ONEUPTIME_UPDATE_BUNDLE",
    );
    expectFileToSay(
      docsPagePath("installation/air-gapped"),
      "ONEUPTIME_UPDATE_BUNDLE=/path/to/oneuptime-air-gap-14.0.103 npm run update",
    );
    expect(faqAnswer("Can we run it with Docker Compose?")).toContain(
      "`air-gap.sh save --compose` saves its images and files, `air-gap.sh load` installs it, and `npm run update` updates to the next release from its folder.",
    );
  });

  test("the phone-home answer names every connection made by default", () => {
    const text: string = faqAnswer("Does OneUptime phone home?");

    expect(text).toContain("daily update check against GitHub's API");
    expect(text).toContain("updateCheck.disabled");
    expect(text).toContain("daily check-in");
    expect(text).toContain("instanceCheckIn.disabled");
    expect(text).toContain("release emails ticked");
    expect(text).toContain("offline license token never does");
  });

  test("the paging answer offers a gateway for SMS and calls, and names push as what needs a route out", () => {
    const text: string = faqAnswer(
      "Can we page people without SMS, calls or push?",
    );

    expect(text).toContain(
      "SMS and calls go through Twilio by default, or through a gateway you run on your network.",
    );
    expect(text).toContain("OneUptime's push relay or Expo");
    expect(text).toContain("so it needs a route out");
  });
});

describe("the claims matrix agrees with the page", () => {
  test("the air-gapped claim lives on this page and names what still calls out", () => {
    const claim: Claim = getClaim("deployment-air-gapped")!;

    expect(claim.sourceUrl).toBe("/enterprise/air-gapped");
    expect(claim.qualifier).toContain("offline license token");
    expect(claim.qualifier).toContain("release emails");
    expect(claim.qualifier).toContain("SMS, calls and push");
  });

  test("nothing the page says points back at the self-hosted page's older wording", () => {
    // The update check never called oneuptime.com: it asks GitHub.
    expectFileNotToSay(
      "packages/Home/Utils/SelfHosted.ts",
      "makes no calls to oneuptime.com",
    );
    // The gateway SMS and calls can go through shipped: nothing still says they cannot.
    expectFileNotToSay(
      "packages/Home/Utils/SelfHosted.ts",
      "SMS, calls and push need their providers",
    );
    expectFileNotToSay(
      "packages/Home/Utils/AirGapped.ts",
      "These need a route to their service.",
    );
  });
});
