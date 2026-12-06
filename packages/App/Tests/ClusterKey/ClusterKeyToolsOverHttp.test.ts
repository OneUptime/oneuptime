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
import { execFile } from "child_process";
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
 * to the doctor's POST - `npm run doctor` and diagnose.sh to the address
 * check's too (#12976), each from a script of its own -, `npm run backup`'s
 * report and a Kubernetes install's
 * backup check-in (packages/App/scripts/backup-check-in.js, #12904) to the
 * backup run's, and the ingress's certificate fetch
 * (packages/Nginx/CertificateFetch.js, #12140) to the certificates'
 * (CLUSTER_KEY_ROUTE_TOOL_CALLERS), as the quickstart's doctor presents its
 * server-secrets volume's to the doctor's (#12818); ClusterKeyGuard holds
 * how each writes that request. Here each runs as it runs on a server, with
 * this machine's node - the doctor as `npm start` ends, in a folder with a
 * config.env, the scripts diagnose.sh hands the app pod and the doctor the
 * app's container with their environment, helm test's with its pod's, the
 * quickstart's doctor with the key file init-secrets writes, the backup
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

const DOCTOR_TOOL: string = "Scripts/Install/Doctor.js";
// `npm run doctor`'s question inside the app's container (#12808).
const APP_CONTAINER_DOCTOR_TOOL: string =
  "Scripts/Install/DoctorInAppContainer.js";
const DIAGNOSE_TOOL: string = "HelmChart/Public/diagnose.sh";
// `helm test`'s pod (#12858).
const HELM_TEST_TOOL: string = "HelmChart/Public/oneuptime/files/helm-test.js";
// `npm run backup`'s report of how the run went (#7026).
const BACKUP_TOOL: string = "Scripts/Install/BackupScriptRun.js";
// The ingress asking the app for the TLS certificates nginx serves (#12140).
const INGRESS_TOOL: string = "packages/Nginx/CertificateFetch.js";
// compose.quickstart.yml's doctor service (#12818).
const QUICKSTART_DOCTOR_TOOL: string = "Scripts/Install/QuickstartDoctor.js";
// A Kubernetes install's backups saying they ran (#12904).
const CHECK_IN_TOOL: string = "packages/App/scripts/backup-check-in.js";
// `npm run doctor`'s request for the address check (#12976).
const DOCTOR_ADDRESS_CHECK_TOOL: string =
  "Scripts/Install/DoctorAddressCheck.js";
// diagnose.sh's second script, which asks for the address check (#12976).
const DIAGNOSE_ADDRESS_CHECK: string = `${DIAGNOSE_TOOL} ADDRESS_CHECK_SCRIPT`;

// A tool's entry, by its file and the script of it that presents the key: diagnose.sh has two.
function entryName(entry: ClusterKeyRouteToolCaller): string {
  return entry.script && entry.script !== "SERVER_FINDINGS_SCRIPT"
    ? `${entry.tool} ${entry.script}`
    : entry.tool;
}

// The path each tool's route is at on the app.
const TOOL_PATHS: Record<string, string> = {
  [DOCTOR_TOOL]: "/api/admin/health/doctor",
  [APP_CONTAINER_DOCTOR_TOOL]: "/api/admin/health/doctor",
  [QUICKSTART_DOCTOR_TOOL]: "/api/admin/health/doctor",
  [DIAGNOSE_TOOL]: "/api/admin/health/doctor",
  [HELM_TEST_TOOL]: "/api/admin/health/doctor",
  [BACKUP_TOOL]: "/api/admin/health/backup-run",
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

// A tool's entry, by its name (entryName).
function toolCaller(tool: string): ClusterKeyRouteToolCaller {
  const entry: ClusterKeyRouteToolCaller | undefined =
    CLUSTER_KEY_ROUTE_TOOL_CALLERS.find(
      (caller: ClusterKeyRouteToolCaller): boolean => {
        return entryName(caller) === tool;
      },
    );

  if (!entry) {
    throw new Error(`${tool} is not in CLUSTER_KEY_ROUTE_TOOL_CALLERS`);
  }

  return entry;
}

/*
 * A node script diagnose.sh hands the app pod - its own findings', or the
 * address check's (#12976): its single quotes hold it whole.
 */
function podScript(tool: string = DIAGNOSE_TOOL): string {
  const name: string = toolCaller(tool).script || "";
  const match: RegExpExecArray | null = new RegExp(
    `^${name}='([^']*)'$`,
    "m",
  ).exec(fs.readFileSync(path.join(REPOSITORY_ROOT, DIAGNOSE_TOOL), "utf8"));

  if (!name || !match) {
    throw new Error(`${DIAGNOSE_TOOL} holds no ${name || "script"}`);
  }

  return match[1]!;
}

// Runs a program with only this environment besides PATH: what it printed.
function runProgram(
  file: string,
  args: Array<string>,
  options: { cwd?: string; env?: Record<string, string> },
): Promise<string> {
  return new Promise<string>(
    (resolve: (output: string) => void, reject: (error: Error) => void) => {
      execFile(
        file,
        args,
        {
          cwd: options.cwd,
          encoding: "utf8",
          env: { PATH: process.env["PATH"] || "", ...(options.env || {}) },
          timeout: 30000,
        },
        (error: Error | null, stdout: string) => {
          if (error) {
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
  // What it prints of ANSWER.
  printed: string;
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

      return await runProgram(process.execPath, ["-e", podScript()], {
        env: { PORT: String(port), ONEUPTIME_SECRET: key },
      });
    },
    printed:
      "fix|Email|Not set up yet: OneUptime cannot send invitations.|Finish it on the Server Setup page.",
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
  },
  [DOCTOR_TOOL]: {
    run: async (
      port: number,
      key: string,
      startApp: (configured: string) => void,
    ): Promise<string> => {
      const directory: string = fs.mkdtempSync(
        path.join(os.tmpdir(), "doctor-key-"),
      );

      try {
        fs.writeFileSync(
          path.join(directory, "config.env"),
          doctorConfig(port, key),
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

        // As npm start ends: node ./Scripts/Install/Doctor.js --after-start, where config.env is.
        return await runProgram(
          process.execPath,
          [path.join(REPOSITORY_ROOT, DOCTOR_TOOL), "--after-start"],
          { cwd: directory },
        );
      } finally {
        fs.rmSync(directory, { recursive: true, force: true });
      }
    },
    printed: "✗ Email: Not set up yet: OneUptime cannot send invitations.",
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
  },
};

describe("the key the installation's own tools present is the key the app accepts", () => {
  let server: Server;
  let port: number = 0;
  let accepts: (presented: unknown) => boolean = (): boolean => {
    return false;
  };
  // Whether the app accepted each key presented to a tool's route.
  const answered: Array<boolean> = [];

  beforeAll(async () => {
    server = createServer((req: IncomingMessage, res: ServerResponse) => {
      if (req.method === "POST" && req.url === toolCaller(INGRESS_TOOL).path) {
        const isAccepted: boolean = accepts(req.headers["clusterkey"]);

        answered.push(isAccepted);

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
          req.url === toolCaller(BACKUP_TOOL).path ||
          req.url === toolCaller(CHECK_IN_TOOL).path ||
          req.url === toolCaller(DOCTOR_ADDRESS_CHECK_TOOL).path)
      ) {
        const isAccepted: boolean = accepts(req.headers["clusterkey"]);
        const isBackupRun: boolean = req.url === toolCaller(BACKUP_TOOL).path;
        const isAddressCheck: boolean =
          req.url === toolCaller(DOCTOR_ADDRESS_CHECK_TOOL).path;

        answered.push(isAccepted);
        res.writeHead(isAccepted ? 200 : 400, {
          "content-type": "application/json",
        });
        res.end(
          JSON.stringify(
            !isAccepted
              ? { message: "Invalid cluster key provided" }
              : isBackupRun
                ? { recorded: true, at: new Date().toISOString() }
                : isAddressCheck
                  ? ADDRESS_CHECK_ANSWER
                  : ANSWER,
          ),
        );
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
      CLUSTER_KEY_ROUTE_TOOL_CALLERS.map(entryName).sort(),
    );

    for (const entry of CLUSTER_KEY_ROUTE_TOOL_CALLERS) {
      expect({ tool: entryName(entry), path: entry.path }).toEqual({
        tool: entryName(entry),
        path: TOOL_PATHS[entryName(entry)],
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

          expect({ tool, answered }).toEqual({ tool, answered: [true] });
          expect(output).toContain(TOOL_RUNS[tool]!.printed);
        },
      );
    },
  );
});
