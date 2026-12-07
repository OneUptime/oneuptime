import {
  CLUSTER_KEY_ROUTE_TOOL_CALLERS,
  ClusterKeyRouteToolCaller,
} from "Common/Tests/Server/TestingUtils/ClusterKeyRoutes";
import {
  ClusterKeyConfiguration,
  OPERATOR_CLUSTER_KEYS,
  restoreClusterKey,
  setClusterKey,
} from "Common/Tests/Server/TestingUtils/ShippedClusterKeys";
import type ClusterKeyAuthorizationType from "Common/Server/Middleware/ClusterKeyAuthorization";
import { JSONObject } from "Common/Types/JSON";
import {
  afterAll,
  beforeAll,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { execFile, ExecFileException } from "child_process";
import fs from "fs";
import { createServer, IncomingMessage, Server, ServerResponse } from "http";
import { AddressInfo } from "net";
import os from "os";
import path from "path";

jest.mock("Common/Server/Utils/Logger", () => {
  return {
    __esModule: true,
    default: {
      debug: jest.fn(),
      info: jest.fn(),
      warn: jest.fn(),
      error: jest.fn(),
    },
    getLogAttributesFromRequest: jest.fn().mockReturnValue({}),
  };
});

/*
 * The key the installation's own tools present is the key the app accepts,
 * whatever characters the operator chose.
 *
 * `npm run doctor` (Scripts/Install/Doctor.js, and its script inside the
 * app's container), HelmChart/Public/diagnose.sh and `helm test` read
 * ONEUPTIME_SECRET from the installation's own configuration and present it
 * to the doctor's POST, and with --bundle to the support bundle's
 * (Scripts/Install/SupportBundle.js and its script inside the app's
 * container, and diagnose.sh's second pod script, #12797), `npm run
 * doctor` and diagnose.sh to the address check's too (#12976), each from a
 * script of its own, `npm run backup`'s report and a Kubernetes install's
 * backup check-in (packages/App/scripts/backup-check-in.js, #12904) to the
 * backup run's, and the ingress's certificate fetch
 * (packages/Nginx/CertificateFetch.js, #12140) to the certificates'
 * (CLUSTER_KEY_ROUTE_TOOL_CALLERS), as the quickstart's doctor presents its
 * server-secrets volume's to the doctor's (#12818), and `npm run doctor --
 * --report` and the chart's doctor CronJob what they saw to the host
 * checks' (#12820); ClusterKeyGuard holds how each writes that request.
 * Here each runs as it runs on a server, with this machine's node - the
 * doctor as `npm start` ends, in a folder with a config.env, the scripts
 * diagnose.sh hands the app pod and the doctor the app's container with
 * their environment, helm test's and the doctor CronJob's with their pod's,
 * the quickstart's doctor with the key file init-secrets writes, the backup
 * check-in as a backup tool runs it in the app's pod, and the certificate
 * fetch with the ingress's - against a
 * server that answers each route as the app's check decides:
 * ClusterKeyAuthorization.isAcceptedClusterKey, in a fresh copy of the
 * product loaded with the ONEUPTIME_SECRET the app runs with. So the way the
 * tools present a key and the way the app compares one cannot drift apart.
 */

type ClusterKeyAuthorizationClass = typeof ClusterKeyAuthorizationType;

type AnyModule = any; // eslint-disable-line @typescript-eslint/no-explicit-any

function require_(modulePath: string): AnyModule {
  // eslint-disable-next-line @typescript-eslint/no-require-imports, @typescript-eslint/no-var-requires
  return require(modulePath);
}

// <repo>/packages/App/Tests/ClusterKey -> <repo>
const REPOSITORY_ROOT: string = path.resolve(__dirname, "../../../..");

// Each tool caller by its tool, and the script of it that presents the key when it has several.
const DOCTOR_TOOL: string = "Scripts/Install/Doctor.js";
// `npm run doctor`'s question inside the app's container (#12808).
const APP_CONTAINER_DOCTOR_TOOL: string =
  "Scripts/Install/DoctorInAppContainer.js";
const DIAGNOSE_FILE: string = "HelmChart/Public/diagnose.sh";
const DIAGNOSE_TOOL: string = `${DIAGNOSE_FILE} SERVER_FINDINGS_SCRIPT`;
// The support bundle diagnose.sh --bundle and npm run doctor -- --bundle put in their archive (#12797).
const DIAGNOSE_BUNDLE_TOOL: string = `${DIAGNOSE_FILE} SUPPORT_BUNDLE_SCRIPT`;
const SUPPORT_BUNDLE_TOOL: string = "Scripts/Install/SupportBundle.js";
// ...and asked inside the app's container when the ingress does not answer.
const APP_CONTAINER_BUNDLE_TOOL: string =
  "Scripts/Install/SupportBundleInAppContainer.js";
// `helm test`'s pod (#12858).
const HELM_TEST_TOOL: string = "HelmChart/Public/oneuptime/files/helm-test.js";
// `npm run backup`'s report of how the run went (#7026).
const BACKUP_TOOL: string = "Scripts/Install/BackupScriptRun.js";
// The ingress asking the app for the TLS certificates nginx serves (#12140).
const INGRESS_TOOL: string = "packages/Nginx/CertificateFetch.js";
// compose.quickstart.yml's doctor service (#12818).
const QUICKSTART_DOCTOR_TOOL: string = "Scripts/Install/QuickstartDoctor.js";
// `npm run doctor -- --report`'s report of what it saw on this host (#12820).
const HOST_CHECKS_TOOL: string = "Scripts/Install/HostChecksReport.js";
// The chart's doctor CronJob's report of what it saw in the cluster (#12820).
const SCHEDULED_DOCTOR_TOOL: string =
  "HelmChart/Public/oneuptime/files/scheduled-doctor.js";
// A Kubernetes install's backups saying they ran (#12904).
const CHECK_IN_TOOL: string = "packages/App/scripts/backup-check-in.js";
// `npm run doctor`'s request for the address check (#12976).
const DOCTOR_ADDRESS_CHECK_TOOL: string =
  "Scripts/Install/DoctorAddressCheck.js";
// diagnose.sh's script that asks for the address check (#12976).
const DIAGNOSE_ADDRESS_CHECK: string = `${DIAGNOSE_FILE} ADDRESS_CHECK_SCRIPT`;

// The path each tool's route is at on the app.
const TOOL_PATHS: Record<string, string> = {
  [DOCTOR_TOOL]: "/api/admin/health/doctor",
  [APP_CONTAINER_DOCTOR_TOOL]: "/api/admin/health/doctor",
  [QUICKSTART_DOCTOR_TOOL]: "/api/admin/health/doctor",
  [DIAGNOSE_TOOL]: "/api/admin/health/doctor",
  [DIAGNOSE_BUNDLE_TOOL]: "/api/admin/health/support-bundle",
  [SUPPORT_BUNDLE_TOOL]: "/api/admin/health/support-bundle",
  [APP_CONTAINER_BUNDLE_TOOL]: "/api/admin/health/support-bundle",
  [HELM_TEST_TOOL]: "/api/admin/health/doctor",
  [BACKUP_TOOL]: "/api/admin/health/backup-run",
  [HOST_CHECKS_TOOL]: "/api/admin/health/host-checks",
  [SCHEDULED_DOCTOR_TOOL]: "/api/admin/health/host-checks",
  [INGRESS_TOOL]: "/api/ingress/certificates",
  [CHECK_IN_TOOL]: "/api/admin/health/backup-run",
  [DOCTOR_ADDRESS_CHECK_TOOL]: "/api/admin/health/address-check",
  [DIAGNOSE_ADDRESS_CHECK]: "/api/admin/health/address-check",
};

// What `npm start` runs Docker Compose through: it exports config.env's settings.
const WITH_CONFIG: string = path.join(
  REPOSITORY_ROOT,
  "Scripts/Install/WithConfig.sh",
);

// The keys an operator chooses, and one with each character of a query string's syntax.
const KEYS: Array<ClusterKeyConfiguration> = [
  ...OPERATOR_CLUSTER_KEYS,
  { label: "+ / = @ & % between letters", value: "Ab+c/d=e@f&g%h" },
];

/*
 * The diagnose.sh the app serves the chart's doctor CronJob, stood in for:
 * the report of a cluster where nothing is wrong, as --scheduled --json
 * prints it.
 */
const DIAGNOSE_PATH: string = "/install/diagnose";
const SCHEDULED_REPORT: JSONObject = {
  schemaVersion: 1,
  tool: "diagnose-sh",
  version: null,
  checkedAt: "2026-12-06T08:00:00Z",
  target: {
    kind: "kubernetes",
    context: null,
    namespace: "oneuptime",
    release: "oneuptime",
    folder: null,
    host: null,
  },
  findings: [],
  skipped: [],
  summary: "No issues detected by automated checks.",
  exitCode: 0,
};
const SCHEDULED_DIAGNOSE: string = [
  "#!/usr/bin/env bash",
  "cat <<'REPORT'",
  JSON.stringify(SCHEDULED_REPORT),
  "REPORT",
  "",
].join("\n");

// The app's answer: one thing to fix, and its version.
const ANSWER: JSONObject = {
  findings: [
    {
      id: "setup-email",
      level: "fix",
      title: "Email",
      sentence: "Not set up yet: OneUptime cannot send invitations.",
      fixSentence: "Finish it on the Server Setup page.",
    },
  ],
  version: { current: "14.0.109" },
};

// The app's answer to the address check (#12976): a proxy that drops WebSockets, and what got through.
const ADDRESS_CHECK_ANSWER: JSONObject = {
  result: {
    checkedAt: "2026-12-06T10:00:00.000Z",
    address: "https://oneuptime.example.com",
    proxy: "nginx",
    server: "nginx/1.24.0",
    proxyHeaders: [],
    forwardedForCount: 2,
    steps: [
      { step: "reach", outcome: "ok", status: 200 },
      { step: "websocket", outcome: "failed", status: 400 },
      { step: "request-size", outcome: "ok", bytes: 50000000 },
    ],
  },
  findings: [
    {
      id: "proxy-blocks-websocket",
      level: "warn",
      title: "Proxy",
      sentence:
        "A proxy in front of OneUptime does not pass WebSocket connections on.",
      fixSentence: "In Nginx, add proxy_set_header Upgrade $http_upgrade;",
      guidePath:
        "/docs/self-hosted/oneuptime-health#the-proxy-in-front-of-oneuptime",
    },
  ],
};

// The app's support bundle: its version, and its answer to the doctor's checks.
const BUNDLE_ANSWER: JSONObject = {
  version: { current: "14.0.109" },
  doctor: ANSWER,
};

/*
 * Whether the app accepts what a caller presents, when it runs with this
 * ONEUPTIME_SECRET: the real check, in a fresh copy of the product.
 */
const acceptances: Map<string, (presented: unknown) => boolean> = new Map();

function appAccepting(configured: string): (presented: unknown) => boolean {
  const known: ((presented: unknown) => boolean) | undefined =
    acceptances.get(configured);

  if (known) {
    return known;
  }

  setClusterKey(configured);

  let accepts: ((presented: unknown) => boolean) | null = null;

  try {
    jest.isolateModules(() => {
      const ClusterKeyAuthorization: ClusterKeyAuthorizationClass = require_(
        "Common/Server/Middleware/ClusterKeyAuthorization",
      ).default;

      accepts = (presented: unknown): boolean => {
        return ClusterKeyAuthorization.isAcceptedClusterKey(presented);
      };
    });
  } finally {
    restoreClusterKey();
  }

  acceptances.set(configured, accepts!);

  return accepts!;
}

// A tool caller's name here: its tool, and its script when it has one.
function nameOfToolCaller(entry: ClusterKeyRouteToolCaller): string {
  return entry.script ? `${entry.tool} ${entry.script}` : entry.tool;
}

// A tool's entry, by its name (nameOfToolCaller).
function toolCaller(tool: string): ClusterKeyRouteToolCaller {
  const entry: ClusterKeyRouteToolCaller | undefined =
    CLUSTER_KEY_ROUTE_TOOL_CALLERS.find(
      (caller: ClusterKeyRouteToolCaller): boolean => {
        return nameOfToolCaller(caller) === tool;
      },
    );

  if (!entry) {
    throw new Error(`${tool} is not in CLUSTER_KEY_ROUTE_TOOL_CALLERS`);
  }

  return entry;
}

/*
 * A node script diagnose.sh hands the app pod - its findings', its support
 * bundle's (#12797) or its address check's (#12976): its single quotes hold
 * it whole.
 */
function podScript(tool: string): string {
  const name: string = toolCaller(tool).script || "";
  const match: RegExpExecArray | null = new RegExp(
    `^${name}='([^']*)'$`,
    "m",
  ).exec(fs.readFileSync(path.join(REPOSITORY_ROOT, DIAGNOSE_FILE), "utf8"));

  if (!name || !match) {
    throw new Error(`${DIAGNOSE_FILE} holds no ${name || "script"}`);
  }

  return match[1]!;
}

/*
 * Settings every program run here is given over its own, while a test sets
 * them: the key in a file (#13114).
 */
let toolEnvironment: Record<string, string> = {};

/*
 * Runs a program with only this environment besides PATH: what it printed,
 * when it ends with 0 or one of the exit codes given.
 */
function runProgram(
  file: string,
  args: Array<string>,
  options: {
    cwd?: string;
    env?: Record<string, string>;
    exitCodes?: Array<number>;
  },
): Promise<string> {
  return new Promise<string>(
    (resolve: (output: string) => void, reject: (error: Error) => void) => {
      execFile(
        file,
        args,
        {
          cwd: options.cwd,
          encoding: "utf8",
          env: {
            PATH: process.env["PATH"] || "",
            ...(options.env || {}),
            ...toolEnvironment,
          },
          timeout: 30000,
        },
        (error: ExecFileException | null, stdout: string) => {
          if (
            error &&
            !(
              typeof error.code === "number" &&
              (options.exitCodes || []).includes(error.code)
            )
          ) {
            reject(error);
            return;
          }

          resolve(stdout);
        },
      );
    },
  );
}

// config.env of a Docker Compose install whose ingress is this port, with this key.
function doctorConfig(port: number, key: string): string {
  return [
    `HOST=127.0.0.1:${port}`,
    "HTTP_PROTOCOL=http",
    "PROVISION_SSL=false",
    `ONEUPTIME_HTTP_PORT=127.0.0.1:${port}`,
    `ONEUPTIME_SECRET=${key}`,
  ].join("\n");
}

interface ToolRun {
  /*
   * Runs the tool with this key in its configuration, against the app at
   * this port, once `startApp` is handed the ONEUPTIME_SECRET the app runs
   * with: what the tool printed.
   */
  run: (
    port: number,
    key: string,
    startApp: (configured: string) => void,
  ) => Promise<string>;
  // What it prints of the app's answer.
  printed: string;
  // The paths it asks the app at, in order: its route's, after the doctor's when it is run by the doctor.
  asks: Array<string>;
}

/*
 * The doctor, with these arguments, where config.env is, with this key,
 * which npm start hands the app too. Its docker answers nothing, as where
 * Docker is stopped, when `withoutDocker`: so it reads none of this
 * machine's containers.
 */
async function runDoctor(
  port: number,
  key: string,
  startApp: (configured: string) => void,
  args: Array<string>,
  withoutDocker: boolean,
): Promise<string> {
  const directory: string = fs.mkdtempSync(
    path.join(os.tmpdir(), "doctor-key-"),
  );
  const bin: string = path.join(directory, "bin");

  try {
    fs.writeFileSync(
      path.join(directory, "config.env"),
      doctorConfig(port, key),
    );
    fs.mkdirSync(bin);
    fs.writeFileSync(
      path.join(bin, "docker"),
      "#!/bin/sh\necho 'Cannot connect to the Docker daemon. Is the docker daemon running?' >&2\nexit 1\n",
      { mode: 0o755 },
    );

    /*
     * config.env's, as npm start hands it to the app: WithConfig.sh
     * exports it, and docker-compose.base.yml passes ONEUPTIME_SECRET on
     * as it is.
     */
    startApp(
      await runProgram(
        "sh",
        [
          WITH_CONFIG,
          process.execPath,
          "-e",
          'process.stdout.write(process.env.ONEUPTIME_SECRET || "")',
        ],
        { cwd: directory },
      ),
    );

    // It ends with 1 when it found something to fix, as ANSWER is.
    return await runProgram(
      process.execPath,
      [path.join(REPOSITORY_ROOT, DOCTOR_TOOL), ...args],
      {
        cwd: directory,
        env: withoutDocker
          ? { PATH: `${bin}:${process.env["PATH"] || ""}` }
          : {},
        exitCodes: [1],
      },
    );
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
}

const TOOL_RUNS: Record<string, ToolRun> = {
  [DIAGNOSE_TOOL]: {
    run: async (
      port: number,
      key: string,
      startApp: (configured: string) => void,
    ): Promise<string> => {
      // Inside the app pod: the app's own environment.
      startApp(key);

      return await runProgram(
        process.execPath,
        ["-e", podScript(DIAGNOSE_TOOL)],
        {
          env: { PORT: String(port), ONEUPTIME_SECRET: key },
        },
      );
    },
    printed:
      "fix|Email|Not set up yet: OneUptime cannot send invitations.|Finish it on the Server Setup page.",
    asks: ["/api/admin/health/doctor"],
  },
  // diagnose.sh --bundle, inside the app pod too (#12797).
  [DIAGNOSE_BUNDLE_TOOL]: {
    run: async (
      port: number,
      key: string,
      startApp: (configured: string) => void,
    ): Promise<string> => {
      startApp(key);

      return await runProgram(
        process.execPath,
        ["-e", podScript(DIAGNOSE_BUNDLE_TOOL)],
        { env: { PORT: String(port), ONEUPTIME_SECRET: key } },
      );
    },
    printed: `BUNDLE\n${JSON.stringify(BUNDLE_ANSWER, null, 2)}`,
    asks: ["/api/admin/health/support-bundle"],
  },
  [HELM_TEST_TOOL]: {
    run: async (
      port: number,
      key: string,
      startApp: (configured: string) => void,
    ): Promise<string> => {
      // The chart gives the test pod the ONEUPTIME_SECRET it gives the app pods.
      startApp(key);

      // As the test pod runs it (`node -e`), with the app's Service at this server and the gateway off.
      return await runProgram(
        process.execPath,
        [
          "-e",
          fs.readFileSync(path.join(REPOSITORY_ROOT, HELM_TEST_TOOL), "utf8"),
        ],
        {
          env: {
            ONEUPTIME_TEST_APP_URL: `http://127.0.0.1:${port}`,
            ONEUPTIME_SECRET: key,
          },
        },
      );
    },
    printed: "Still to set up on this server: Email.",
    asks: ["/api/admin/health/doctor"],
  },
  [APP_CONTAINER_DOCTOR_TOOL]: {
    run: async (
      port: number,
      key: string,
      startApp: (configured: string) => void,
    ): Promise<string> => {
      // Inside the app's container: the app's own environment.
      startApp(key);

      // As DoctorInContainers.js runs it there: `node -e`, with the file's text.
      return await runProgram(
        process.execPath,
        [
          "-e",
          fs.readFileSync(
            path.join(REPOSITORY_ROOT, APP_CONTAINER_DOCTOR_TOOL),
            "utf8",
          ),
        ],
        { env: { PORT: String(port), ONEUPTIME_SECRET: key } },
      );
    },
    printed: 'oneuptime-doctor-answer:{"status":200,',
    asks: ["/api/admin/health/doctor"],
  },
  // npm run doctor -- --bundle's question inside the app's container (#12797).
  [APP_CONTAINER_BUNDLE_TOOL]: {
    run: async (
      port: number,
      key: string,
      startApp: (configured: string) => void,
    ): Promise<string> => {
      startApp(key);

      // As SupportBundle.js runs it there: `node -e`, with the file's text.
      return await runProgram(
        process.execPath,
        [
          "-e",
          fs.readFileSync(
            path.join(REPOSITORY_ROOT, APP_CONTAINER_BUNDLE_TOOL),
            "utf8",
          ),
        ],
        { env: { PORT: String(port), ONEUPTIME_SECRET: key } },
      );
    },
    printed: `oneuptime-doctor-answer:${JSON.stringify({
      status: 200,
      body: JSON.stringify(BUNDLE_ANSWER),
    })}`,
    asks: ["/api/admin/health/support-bundle"],
  },
  [DOCTOR_TOOL]: {
    run: async (
      port: number,
      key: string,
      startApp: (configured: string) => void,
    ): Promise<string> => {
      // As npm start ends: node ./Scripts/Install/Doctor.js --after-start.
      return await runDoctor(port, key, startApp, ["--after-start"], false);
    },
    printed: "✗ Email: Not set up yet: OneUptime cannot send invitations.",
    asks: ["/api/admin/health/doctor"],
  },
  // npm run doctor -- --bundle: its archive holds the bundle the app answered (#12797).
  [SUPPORT_BUNDLE_TOOL]: {
    run: async (
      port: number,
      key: string,
      startApp: (configured: string) => void,
    ): Promise<string> => {
      // As npm run doctor -- --bundle runs it, where Docker is stopped: the archive the app's answer still goes in.
      return await runDoctor(port, key, startApp, ["--bundle"], true);
    },
    printed: `  ${"bundle.json".padEnd(18)} OneUptime's support bundle`,
    asks: ["/api/admin/health/doctor", "/api/admin/health/support-bundle"],
  },
  [QUICKSTART_DOCTOR_TOOL]: {
    run: async (
      port: number,
      key: string,
      startApp: (configured: string) => void,
    ): Promise<string> => {
      const directory: string = fs.mkdtempSync(
        path.join(os.tmpdir(), "quickstart-doctor-key-"),
      );

      try {
        // As init-secrets writes it to the server-secrets volume: the key alone.
        fs.writeFileSync(path.join(directory, "ONEUPTIME_SECRET"), key);

        // The app reads that file with "$(cat ...)", which keeps it as it is.
        startApp(key);

        /*
         * The doctor service, at the app's name on the quickstart's network:
         * here this server. No datastore answers and it has no Docker
         * socket, so it finds things to fix: --exit-zero, as runProgram
         * takes only a run that exits 0.
         */
        return await runProgram(
          process.execPath,
          [path.join(REPOSITORY_ROOT, QUICKSTART_DOCTOR_TOOL), "--exit-zero"],
          {
            env: {
              SERVER_APP_HOSTNAME: "127.0.0.1",
              APP_PORT: String(port),
              DOCTOR_SECRETS_FOLDER: directory,
              DOCTOR_DOCKER_SOCKET: path.join(directory, "docker.sock"),
              DATABASE_HOST: "127.0.0.1",
              DATABASE_PORT: "1",
              VALKEY_HOST: "127.0.0.1",
              VALKEY_PORT: "1",
              CLICKHOUSE_HOST: "127.0.0.1",
              CLICKHOUSE_PORT: "1",
            },
          },
        );
      } finally {
        fs.rmSync(directory, { recursive: true, force: true });
      }
    },
    printed: "✗ Email: Not set up yet: OneUptime cannot send invitations.",
    asks: ["/api/admin/health/doctor"],
  },
  [BACKUP_TOOL]: {
    run: async (
      port: number,
      key: string,
      startApp: (configured: string) => void,
    ): Promise<string> => {
      const directory: string = fs.mkdtempSync(
        path.join(os.tmpdir(), "backup-key-"),
      );

      try {
        fs.writeFileSync(
          path.join(directory, "config.env"),
          doctorConfig(port, key),
        );
        fs.writeFileSync(path.join(directory, "db-17.backup"), "PGDMP dump");

        startApp(
          await runProgram(
            "sh",
            [
              WITH_CONFIG,
              process.execPath,
              "-e",
              'process.stdout.write(process.env.ONEUPTIME_SECRET || "")',
            ],
            { cwd: directory },
          ),
        );

        // As backup.sh runs it: through WithConfig.sh, once pg_dump is done.
        return await runProgram(
          "sh",
          [
            WITH_CONFIG,
            process.execPath,
            path.join(REPOSITORY_ROOT, BACKUP_TOOL),
            "0",
            path.join(directory, "db-17.backup"),
          ],
          { cwd: directory },
        );
      } finally {
        fs.rmSync(directory, { recursive: true, force: true });
      }
    },
    printed: "OneUptime was told about this backup",
    asks: ["/api/admin/health/backup-run"],
  },
  // npm run doctor -- --report (#12820): it asks the doctor's route, then tells the host checks' what it saw.
  [HOST_CHECKS_TOOL]: {
    run: async (
      port: number,
      key: string,
      startApp: (configured: string) => void,
    ): Promise<string> => {
      // As npm start schedules it, where config.env is, without --quiet.
      return await runDoctor(
        port,
        key,
        startApp,
        ["--report", "--every", "15m"],
        false,
      );
    },
    printed: "OneUptime Health was told what this run found",
    asks: ["/api/admin/health/doctor", "/api/admin/health/host-checks"],
  },
  [SCHEDULED_DOCTOR_TOOL]: {
    run: async (
      port: number,
      key: string,
      startApp: (configured: string) => void,
    ): Promise<string> => {
      // The CronJob's pod and the app run with the key the chart gives every pod.
      startApp(key);

      // As the CronJob's pod runs it (`node -e`), with its environment, at the app's address.
      return await runProgram(
        process.execPath,
        [
          "-e",
          fs.readFileSync(
            path.join(REPOSITORY_ROOT, SCHEDULED_DOCTOR_TOOL),
            "utf8",
          ),
        ],
        {
          env: {
            ONEUPTIME_DOCTOR_APP_URL: `http://127.0.0.1:${port}`,
            ONEUPTIME_DOCTOR_NAMESPACE: "oneuptime",
            ONEUPTIME_DOCTOR_RELEASE: "oneuptime",
            ONEUPTIME_DOCTOR_EVERY_MINUTES: "15",
            TMPDIR: os.tmpdir(),
            ONEUPTIME_SECRET: key,
          },
        },
      );
    },
    printed:
      "OneUptime Health was told what the cluster's doctor found, and lists it under Seen from the cluster.",
    asks: ["/api/admin/health/host-checks"],
  },
  [INGRESS_TOOL]: {
    run: async (
      port: number,
      key: string,
      startApp: (configured: string) => void,
    ): Promise<string> => {
      // The ingress and the app run with the same ONEUPTIME_SECRET, as the chart and docker-compose.base.yml hand both.
      startApp(key);

      /*
       * In the ingress's container: the app where nginx proxies to it. No
       * PROVISION_SSL, so it asks for the custom domains' certificates
       * alone, of which there are none: nothing is written.
       */
      return await runProgram(
        process.execPath,
        [path.join(REPOSITORY_ROOT, INGRESS_TOOL), "--once"],
        {
          env: {
            SERVER_APP_HOSTNAME: "127.0.0.1",
            APP_PORT: String(port),
            ONEUPTIME_SECRET: key,
          },
        },
      );
    },
    printed:
      "Copied the custom domains' certificates from the app: 0 certificates, 0 files written.",
    asks: ["/api/ingress/certificates"],
  },
  /*
   * diagnose.sh's address check (#12976): inside the app pod, as the
   * findings' script, with the pod's environment and the address it opens.
   */
  [DIAGNOSE_ADDRESS_CHECK]: {
    run: async (
      port: number,
      key: string,
      startApp: (configured: string) => void,
    ): Promise<string> => {
      startApp(key);

      return await runProgram(
        process.execPath,
        ["-e", podScript(DIAGNOSE_ADDRESS_CHECK)],
        {
          env: {
            PORT: String(port),
            ONEUPTIME_SECRET: key,
            HOST: "oneuptime.example.com",
            HTTP_PROTOCOL: "https",
          },
        },
      );
    },
    printed:
      "warn|Proxy|A proxy in front of OneUptime does not pass WebSocket connections on.|In Nginx, add proxy_set_header Upgrade $http_upgrade;|proxy-blocks-websocket|https://oneuptime.com/docs/self-hosted/oneuptime-health#the-proxy-in-front-of-oneuptime",
    asks: ["/api/admin/health/address-check"],
  },
  /*
   * `npm run doctor`'s request for the address check (#12976): as
   * Doctor.js asks it, with config.env's settings, at the ingress this
   * server stands in for.
   */
  [DOCTOR_ADDRESS_CHECK_TOOL]: {
    run: async (
      port: number,
      key: string,
      startApp: (configured: string) => void,
    ): Promise<string> => {
      const directory: string = fs.mkdtempSync(
        path.join(os.tmpdir(), "doctor-address-check-key-"),
      );

      try {
        fs.writeFileSync(
          path.join(directory, "config.env"),
          doctorConfig(port, key),
        );

        startApp(
          await runProgram(
            "sh",
            [
              WITH_CONFIG,
              process.execPath,
              "-e",
              'process.stdout.write(process.env.ONEUPTIME_SECRET || "")',
            ],
            { cwd: directory },
          ),
        );

        return await runProgram(
          process.execPath,
          [
            "-e",
            [
              'const fs = require("fs");',
              `const { readSettings } = require(${JSON.stringify(path.join(REPOSITORY_ROOT, "Scripts/Install/ReplacePlaceholderSecrets.js"))});`,
              `const { askAddressCheck } = require(${JSON.stringify(path.join(REPOSITORY_ROOT, DOCTOR_ADDRESS_CHECK_TOOL))});`,
              'askAddressCheck({}, readSettings(fs.readFileSync("config.env", "utf8"))).then((answer) => {',
              "  process.stdout.write(JSON.stringify(answer));",
              "});",
            ].join("\n"),
          ],
          { cwd: directory },
        );
      } finally {
        fs.rmSync(directory, { recursive: true, force: true });
      }
    },
    printed:
      '"status":200,"body":"{\\"result\\":{\\"checkedAt\\":\\"2026-12-06T10:00:00.000Z\\"',
    asks: ["/api/admin/health/address-check"],
  },
  [CHECK_IN_TOOL]: {
    run: async (
      port: number,
      key: string,
      startApp: (configured: string) => void,
    ): Promise<string> => {
      // In the app's pod, as a backup tool runs it: the pod's own environment, which names the app's Service.
      startApp(key);

      return await runProgram(
        process.execPath,
        [path.join(REPOSITORY_ROOT, CHECK_IN_TOOL), "succeeded"],
        {
          env: {
            SERVER_APP_HOSTNAME: "127.0.0.1",
            APP_PORT: String(port),
            ONEUPTIME_SECRET: key,
          },
        },
      );
    },
    printed: "OneUptime was told that a backup succeeded.",
    asks: ["/api/admin/health/backup-run"],
  },
};

describe("the key the installation's own tools present is the key the app accepts", () => {
  let server: Server;
  let port: number = 0;
  let accepts: (presented: unknown) => boolean = (): boolean => {
    return false;
  };
  // Whether the app accepted each key presented to a tool's route, and at which path.
  const answered: Array<{ path: string; accepted: boolean }> = [];

  beforeAll(async () => {
    server = createServer((req: IncomingMessage, res: ServerResponse) => {
      if (req.method === "POST" && req.url === toolCaller(INGRESS_TOOL).path) {
        const isAccepted: boolean = accepts(req.headers["clusterkey"]);

        answered.push({ path: req.url || "", accepted: isAccepted });

        // As IngressCertificates answers: its lines, then the last one, or the check's refusal.
        res.writeHead(
          isAccepted ? 200 : 400,
          isAccepted
            ? { "content-type": "application/x-ndjson; charset=utf-8" }
            : { "content-type": "application/json" },
        );
        res.end(
          isAccepted
            ? `${JSON.stringify({ end: true, etag: "e0", unchanged: false, count: 0 })}\n`
            : JSON.stringify({ message: "Invalid cluster key provided" }),
        );
        return;
      }

      if (
        req.method === "POST" &&
        (req.url === toolCaller(DOCTOR_TOOL).path ||
          req.url === toolCaller(SUPPORT_BUNDLE_TOOL).path ||
          req.url === toolCaller(BACKUP_TOOL).path ||
          req.url === toolCaller(CHECK_IN_TOOL).path ||
          req.url === toolCaller(HOST_CHECKS_TOOL).path ||
          req.url === toolCaller(DOCTOR_ADDRESS_CHECK_TOOL).path)
      ) {
        const isAccepted: boolean = accepts(req.headers["clusterkey"]);
        const isBackupRun: boolean = req.url === toolCaller(BACKUP_TOOL).path;
        const isSupportBundle: boolean =
          req.url === toolCaller(SUPPORT_BUNDLE_TOOL).path;
        const isHostChecks: boolean =
          req.url === toolCaller(HOST_CHECKS_TOOL).path;
        const isAddressCheck: boolean =
          req.url === toolCaller(DOCTOR_ADDRESS_CHECK_TOOL).path;

        answered.push({ path: req.url || "", accepted: isAccepted });
        res.writeHead(isAccepted ? 200 : 400, {
          "content-type": "application/json",
        });
        res.end(
          JSON.stringify(
            !isAccepted
              ? { message: "Invalid cluster key provided" }
              : isBackupRun
                ? { recorded: true, at: new Date().toISOString() }
                : isSupportBundle
                  ? BUNDLE_ANSWER
                  : isHostChecks
                    ? {
                        received: true,
                        source: "host",
                        receivedAt: new Date().toISOString(),
                        findings: 0,
                      }
                    : isAddressCheck
                      ? ADDRESS_CHECK_ANSWER
                      : ANSWER,
          ),
        );
        return;
      }

      // The release's diagnose.sh, which the chart's doctor CronJob runs.
      if (req.method === "GET" && req.url === DIAGNOSE_PATH) {
        res.writeHead(200, { "content-type": "text/x-shellscript" });
        res.end(SCHEDULED_DIAGNOSE);
        return;
      }

      // The doctor's ready check, at the ingress: OneUptime answers.
      res.writeHead(req.method === "GET" ? 200 : 404);
      res.end("ok");
    });

    await new Promise<void>((resolve: () => void) => {
      server.listen(0, "127.0.0.1", resolve);
    });
    port = (server.address() as AddressInfo).port;
  });

  afterAll(async () => {
    await new Promise<void>((resolve: () => void) => {
      server.close(() => {
        resolve();
      });
    });
  });

  test("every tool that presents the key is run here, at its route's path", () => {
    expect(Object.keys(TOOL_RUNS).sort()).toEqual(
      CLUSTER_KEY_ROUTE_TOOL_CALLERS.map(nameOfToolCaller).sort(),
    );

    for (const entry of CLUSTER_KEY_ROUTE_TOOL_CALLERS) {
      const tool: string = nameOfToolCaller(entry);

      expect({ tool, path: entry.path }).toEqual({
        tool,
        path: TOOL_PATHS[tool],
      });
      expect({ tool, asks: TOOL_RUNS[tool]!.asks.slice(-1) }).toEqual({
        tool,
        asks: [entry.path],
      });
    }
  });

  describe.each(KEYS)(
    "a key $label",
    (configuration: ClusterKeyConfiguration) => {
      const key: string = configuration.value!;

      test.each(Object.keys(TOOL_RUNS))(
        "%s presents it as the app accepts it, and reads the app's answer",
        async (tool: string) => {
          answered.length = 0;

          const output: string = await TOOL_RUNS[tool]!.run(
            port,
            key,
            (configured: string): void => {
              accepts = appAccepting(configured);
            },
          );

          expect({ tool, answered }).toEqual({
            tool,
            answered: TOOL_RUNS[tool]!.asks.map(
              (asked: string): { path: string; accepted: boolean } => {
                return { path: asked, accepted: true };
              },
            ),
          });
          expect(output).toContain(TOOL_RUNS[tool]!.printed);
        },
      );
    },
  );

  /*
   * #13114: where OneUptime's pods and containers run, the app reads its key
   * from the file ONEUPTIME_SECRET_FILE names when it is set, which wins over
   * ONEUPTIME_SECRET (#12881). Each tool that runs there, or in the chart's
   * pods beside them, reads the same file: given one that holds the key the
   * app runs with, and an ONEUPTIME_SECRET it does not, each is accepted.
   */
  describe("with the key in the file ONEUPTIME_SECRET_FILE names", () => {
    const keyFileTools: Array<string> = CLUSTER_KEY_ROUTE_TOOL_CALLERS.filter(
      (entry: ClusterKeyRouteToolCaller): boolean => {
        return entry.key.startsWith("keyFile ? readKey(keyFile) : ");
      },
    ).map(nameOfToolCaller);
    let folder: string = "";

    beforeAll(() => {
      folder = fs.mkdtempSync(path.join(os.tmpdir(), "cluster-key-file-"));
    });

    afterAll(() => {
      toolEnvironment = {};
      fs.rmSync(folder, { recursive: true, force: true });
    });

    test("every tool that runs where OneUptime runs reads it, and none on a Docker Compose host", () => {
      expect([...keyFileTools].sort()).toEqual(
        [
          DIAGNOSE_TOOL,
          DIAGNOSE_BUNDLE_TOOL,
          DIAGNOSE_ADDRESS_CHECK,
          HELM_TEST_TOOL,
          APP_CONTAINER_DOCTOR_TOOL,
          APP_CONTAINER_BUNDLE_TOOL,
          SCHEDULED_DOCTOR_TOOL,
          INGRESS_TOOL,
          CHECK_IN_TOOL,
        ].sort(),
      );
    });

    test.each(keyFileTools)(
      "%s presents the key in the file, not ONEUPTIME_SECRET, and the app accepts it",
      async (tool: string) => {
        const key: string = "Ab+c/d=e@f&g%h";
        const file: string = path.join(folder, "oneuptime-secret");

        // With the line break a secret store's file ends with.
        fs.writeFileSync(file, `${key}\n`);
        answered.length = 0;
        toolEnvironment = {
          ONEUPTIME_SECRET: "the-chart-s-own-key",
          ONEUPTIME_SECRET_FILE: file,
        };

        try {
          const output: string = await TOOL_RUNS[tool]!.run(
            port,
            key,
            (configured: string): void => {
              accepts = appAccepting(configured);
            },
          );

          expect({ tool, answered }).toEqual({
            tool,
            answered: TOOL_RUNS[tool]!.asks.map(
              (asked: string): { path: string; accepted: boolean } => {
                return { path: asked, accepted: true };
              },
            ),
          });
          // The scripts in the app's container name the file in their answer, for the doctor to name.
          expect(output).toContain(
            TOOL_RUNS[tool]!.printed.replace(
              "oneuptime-doctor-answer:{",
              `oneuptime-doctor-answer:{"keyFile":${JSON.stringify(file)},`,
            ),
          );
        } finally {
          toolEnvironment = {};
        }
      },
    );
  });
});
