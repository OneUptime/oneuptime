"use strict";

/**
 * A Kubernetes install's backups tell OneUptime that they ran (#12904):
 * packages/App/scripts/backup-check-in.js, in the app's image, posts how a
 * backup went to the app's /api/admin/health/backup-run with the cluster key,
 * so the Backups item of Server Setup is measured, not an admin's word for
 * good. Any backup tool runs it in the app's pod (`succeeded` or `failed`);
 * the chart's hourly CronJob runs it for CloudNativePG's backups
 * (`cloudnativepg`), reading the newest Backup of the release's cluster from
 * the Kubernetes API, as its service account.
 *
 * Its rules, each tested here, against a stand-in API server and app:
 *   - a backup tool says succeeded or failed, and may say when the backup
 *     finished and how big it is; anything else is refused, and nothing is
 *     sent;
 *   - for CloudNativePG, the newest Backup of the release's cluster decides,
 *     never another cluster's; one still pending or running, or none at
 *     all, sends nothing;
 *   - it says when that backup finished (status.stoppedAt), so the same
 *     backup sent again an hour later does not look new and the item goes
 *     out of date once the backups stop; a failed one with no stoppedAt is
 *     dated when it started;
 *   - every page of Backups is read;
 *   - the cluster key goes URI-encoded in the clusterkey header, and only to
 *     the app, at the address the chart names it to every pod: a redirect
 *     is not followed; a key OneUptime ships is never sent;
 *   - anything that did not tell OneUptime fails the Job, or the hook.
 *
 * The chart renders the CronJob (tests/cnpg-backup-report_test.yaml), which
 * runs the script's port in the app's image (below); the server
 * reads what it sends (Common's BackupScriptRun tests), and ClusterKeyGuard
 * and App's ClusterKeyToolsOverHttp hold how it presents the key.
 */

const fs = require("fs");
const http = require("http");
const os = require("os");
const path = require("path");
const { execFile } = require("child_process");

const REPO_ROOT = path.resolve(__dirname, "../..");
const SCRIPT = path.join(REPO_ROOT, "packages/App/scripts/backup-check-in.js");
const CHECK_IN_TYPES = path.join(
  REPO_ROOT,
  "packages/Common/Types/Backup/BackupScriptRun.ts",
);
const CRON_JOB = path.join(
  REPO_ROOT,
  "HelmChart/Public/oneuptime/templates/postgresql-cnpg-backup-report.yaml",
);
const APP_DOCKERFILE = path.join(REPO_ROOT, "rust/Dockerfile.app");

const NAMESPACE = "oneuptime";
const CLUSTER = "ou-postgresql-cnpg";
const TOKEN = "service-account-token";
const SECRET = "Ab+c/d=e@f&g%h-" + "k".repeat(40);
const BACKUPS_PATH = `/apis/postgresql.cnpg.io/v1/namespaces/${NAMESPACE}/backups`;

// A Backup as CloudNativePG writes it.
const backupOf = (data) => {
  return {
    apiVersion: "postgresql.cnpg.io/v1",
    kind: "Backup",
    metadata: {
      name: data.name,
      namespace: NAMESPACE,
      creationTimestamp: data.createdAt,
    },
    spec: {
      cluster: { name: data.cluster || CLUSTER },
      method: "volumeSnapshot",
    },
    status: {
      ...(data.phase ? { phase: data.phase } : {}),
      ...(data.startedAt ? { startedAt: data.startedAt } : {}),
      ...(data.stoppedAt ? { stoppedAt: data.stoppedAt } : {}),
    },
  };
};

describe("packages/App/scripts/backup-check-in.js, run as a backup tool and the CronJob run it", () => {
  let directory;
  let servers = [];

  const serve = async (handler) => {
    const server = http.createServer(handler);
    await new Promise((resolve) => {
      server.listen(0, "127.0.0.1", resolve);
    });
    servers.push(server);
    return server.address().port;
  };

  /*
   * The API server: the Backups in pages of `pageSize` (each request's
   * limit), or the status it is told to answer with. Keeps what it was asked.
   */
  const apiServer = async (data) => {
    const requests = [];
    const port = await serve((req, res) => {
      const asked = new URL(req.url, "http://localhost");
      requests.push({
        path: asked.pathname,
        limit: asked.searchParams.get("limit"),
        continue: asked.searchParams.get("continue"),
        authorization: req.headers["authorization"],
      });

      if (data.status) {
        res.writeHead(data.status, { "content-type": "application/json" });
        res.end(JSON.stringify({ kind: "Status", message: "refused" }));
        return;
      }

      if (asked.pathname !== BACKUPS_PATH) {
        res.writeHead(404);
        res.end();
        return;
      }

      const items = data.items || [];
      const size = data.pageSize || items.length || 1;
      const start = parseInt(asked.searchParams.get("continue") || "0", 10);
      const next = start + size < items.length ? String(start + size) : "";

      res.writeHead(200, { "content-type": "application/json" });
      res.end(
        JSON.stringify({
          kind: "BackupList",
          metadata: next ? { continue: next } : {},
          items: items.slice(start, start + size),
        }),
      );
    });

    return { url: `http://127.0.0.1:${port}`, requests };
  };

  // The app: answers `status`, and keeps what was posted.
  const appServer = async (status, headers) => {
    const received = [];
    const port = await serve((req, res) => {
      let body = "";
      req.on("data", (chunk) => {
        body += chunk;
      });
      req.on("end", () => {
        received.push({
          method: req.method,
          url: req.url,
          clusterkey: req.headers["clusterkey"],
          contentType: req.headers["content-type"],
          body: body ? JSON.parse(body) : null,
        });
        res.writeHead(status || 200, {
          "content-type": "application/json",
          ...(headers || {}),
        });
        res.end(
          JSON.stringify(
            status && status >= 400
              ? { message: "Invalid cluster key provided" }
              : { recorded: true },
          ),
        );
      });
    });

    return { port, url: `http://127.0.0.1:${port}`, received };
  };

  // Runs the script with these arguments, as a pod of the chart runs it: the app's Service is this app.
  const runCheckIn = (args, app, env) => {
    return new Promise((resolve) => {
      execFile(
        process.execPath,
        [SCRIPT, ...args],
        {
          encoding: "utf8",
          env: {
            PATH: process.env.PATH || "",
            SERVER_APP_HOSTNAME: "127.0.0.1",
            APP_PORT: String(app.port),
            ONEUPTIME_SECRET: SECRET,
            ...env,
          },
          timeout: 30000,
        },
        (error, stdout) => {
          resolve({ code: error ? error.code : 0, stdout: stdout });
        },
      );
    });
  };

  // As the chart's CronJob runs it: for the release's cluster, with its service account.
  const runReport = (api, app, env) => {
    return runCheckIn(["cloudnativepg"], app, {
      ONEUPTIME_BACKUP_REPORT_NAMESPACE: NAMESPACE,
      ONEUPTIME_BACKUP_REPORT_CLUSTER: CLUSTER,
      ONEUPTIME_BACKUP_REPORT_SERVICE_ACCOUNT_DIR: directory,
      ONEUPTIME_BACKUP_REPORT_API_URL: api.url,
      ...env,
    });
  };

  beforeEach(() => {
    directory = fs.mkdtempSync(path.join(os.tmpdir(), "backup-check-in-"));
    fs.writeFileSync(path.join(directory, "token"), `${TOKEN}\n`);
    fs.writeFileSync(path.join(directory, "ca.crt"), "not used over http");
  });

  afterEach(async () => {
    for (const server of servers) {
      await new Promise((resolve) => {
        server.close(resolve);
      });
    }
    servers = [];
    fs.rmSync(directory, { recursive: true, force: true });
  });

  describe("any backup tool", () => {
    test("a backup that succeeded: told so, from Kubernetes, with the key URI-encoded, at the app's Service", async () => {
      const app = await appServer(200);

      const result = await runCheckIn(["succeeded"], app);

      expect(result.code).toBe(0);
      expect(app.received).toEqual([
        {
          method: "POST",
          url: "/api/admin/health/backup-run",
          clusterkey: encodeURIComponent(SECRET),
          contentType: "application/json",
          body: { succeeded: true, source: "kubernetes" },
        },
      ]);
      expect(result.stdout).toContain(
        "OneUptime was told that a backup succeeded. The Backups item of the Admin Dashboard's Server Setup page shows it.",
      );
    });

    test("when it finished and how big it is, as the tool says them; a failed one is told as failed", async () => {
      const app = await appServer(200);

      const succeeded = await runCheckIn(
        [
          "succeeded",
          "--finished-at",
          "2026-12-04T03:01:13+01:00",
          "--size-bytes=1048576",
        ],
        app,
      );
      const failed = await runCheckIn(
        ["failed", "--finished-at=2026-12-04T03:00:40Z"],
        app,
      );

      expect(succeeded.code).toBe(0);
      expect(failed.code).toBe(0);
      expect(
        app.received.map((request) => {
          return request.body;
        }),
      ).toEqual([
        {
          succeeded: true,
          finishedAt: "2026-12-04T02:01:13.000Z",
          sizeInBytes: 1048576,
          source: "kubernetes",
        },
        {
          succeeded: false,
          finishedAt: "2026-12-04T03:00:40.000Z",
          source: "kubernetes",
        },
      ]);
      expect(failed.stdout).toContain(
        "OneUptime was told that a backup failed at 2026-12-04T03:00:40.000Z.",
      );
    });

    test("anything but succeeded or failed, a time that is none, or a size that is no number: said, nothing sent, and it fails", async () => {
      const app = await appServer(200);

      for (const args of [
        [],
        ["ok"],
        ["succeeded", "--size", "12"],
        ["succeeded", "--finished-at", "yesterday"],
        ["succeeded", "--finished-at"],
        ["succeeded", "--size-bytes", "-1"],
        ["succeeded", "--size-bytes", "1.5"],
      ]) {
        const result = await runCheckIn(args, app);

        expect({ args, code: result.code }).toEqual({ args, code: 1 });
        expect(result.stdout).toMatch(
          /Say how the backup went|--finished-at takes|--size-bytes takes/,
        );
      }

      expect(app.received).toEqual([]);
    });

    test("in the app's own pod, where no Service is named, it tells the app itself, at its port", async () => {
      const app = await appServer(200);

      const result = await runCheckIn(["succeeded"], app, {
        SERVER_APP_HOSTNAME: "",
        APP_PORT: "",
        PORT: String(app.port),
      });

      expect(result.code).toBe(0);
      expect(app.received).toHaveLength(1);
    });
  });

  describe("CloudNativePG's backups, as the chart's CronJob runs it", () => {
    test("the newest completed backup of the release's cluster: told as succeeded, with when it finished, from Kubernetes", async () => {
      const api = await apiServer({
        items: [
          backupOf({
            name: "ou-postgresql-cnpg-20261203030000",
            createdAt: "2026-12-03T03:00:00Z",
            phase: "completed",
            stoppedAt: "2026-12-03T03:01:00Z",
          }),
          backupOf({
            name: "ou-postgresql-cnpg-20261204030000",
            createdAt: "2026-12-04T03:00:00Z",
            phase: "completed",
            startedAt: "2026-12-04T03:00:02Z",
            stoppedAt: "2026-12-04T03:01:13Z",
          }),
          // Another cluster's, newer, in the same namespace: never this release's.
          backupOf({
            name: "other-20261205030000",
            cluster: "other",
            createdAt: "2026-12-05T03:00:00Z",
            phase: "failed",
          }),
        ],
      });
      const app = await appServer(200);

      const result = await runReport(api, app);

      expect(result.code).toBe(0);
      expect(api.requests).toEqual([
        {
          path: BACKUPS_PATH,
          limit: "500",
          continue: null,
          authorization: `Bearer ${TOKEN}`,
        },
      ]);
      expect(app.received).toEqual([
        {
          method: "POST",
          url: "/api/admin/health/backup-run",
          clusterkey: encodeURIComponent(SECRET),
          contentType: "application/json",
          body: {
            succeeded: true,
            finishedAt: "2026-12-04T03:01:13.000Z",
            source: "kubernetes",
          },
        },
      ]);
      expect(result.stdout).toContain(
        `OneUptime was told that the newest backup of ${CLUSTER}, ou-postgresql-cnpg-20261204030000, completed at 2026-12-04T03:01:13.000Z.`,
      );
    });

    test("a failed backup is told as failed, dated when it stopped, or when it started when it never did", async () => {
      const stopped = await apiServer({
        items: [
          backupOf({
            name: "ou-postgresql-cnpg-20261204030000",
            createdAt: "2026-12-04T03:00:00Z",
            phase: "failed",
            startedAt: "2026-12-04T03:00:02Z",
            stoppedAt: "2026-12-04T03:00:40Z",
          }),
        ],
      });
      const neverStopped = await apiServer({
        items: [
          backupOf({
            name: "ou-postgresql-cnpg-20261204030000",
            createdAt: "2026-12-04T03:00:00Z",
            phase: "failed",
            startedAt: "2026-12-04T03:00:02Z",
          }),
        ],
      });
      const app = await appServer(200);

      const first = await runReport(stopped, app);
      const second = await runReport(neverStopped, app);

      expect(first.code).toBe(0);
      expect(second.code).toBe(0);
      expect(
        app.received.map((request) => {
          return request.body;
        }),
      ).toEqual([
        {
          succeeded: false,
          finishedAt: "2026-12-04T03:00:40.000Z",
          source: "kubernetes",
        },
        {
          succeeded: false,
          finishedAt: "2026-12-04T03:00:02.000Z",
          source: "kubernetes",
        },
      ]);
    });

    test("the newest backup still running, or none yet: nothing is sent, and the Job succeeds", async () => {
      const running = await apiServer({
        items: [
          backupOf({
            name: "ou-postgresql-cnpg-20261203030000",
            createdAt: "2026-12-03T03:00:00Z",
            phase: "completed",
            stoppedAt: "2026-12-03T03:01:00Z",
          }),
          backupOf({
            name: "ou-postgresql-cnpg-20261204030000",
            createdAt: "2026-12-04T03:00:00Z",
            phase: "running",
          }),
        ],
      });
      const none = await apiServer({
        items: [
          backupOf({
            name: "other-20261204030000",
            cluster: "other",
            createdAt: "2026-12-04T03:00:00Z",
            phase: "completed",
          }),
        ],
      });
      const app = await appServer(200);

      const whileRunning = await runReport(running, app);
      const withNone = await runReport(none, app);

      expect(whileRunning.code).toBe(0);
      expect(whileRunning.stdout).toContain(
        "is running, so it is not told yet",
      );
      expect(withNone.code).toBe(0);
      expect(withNone.stdout).toContain(`${CLUSTER} has no backup yet`);
      expect(app.received).toEqual([]);
    });

    test("reads every page of Backups: the newest may be on the last", async () => {
      const items = [];

      for (let day = 1; day <= 5; day++) {
        items.push(
          backupOf({
            name: `ou-postgresql-cnpg-2026120${day}030000`,
            createdAt: `2026-12-0${day}T03:00:00Z`,
            phase: "completed",
            stoppedAt: `2026-12-0${day}T03:01:00Z`,
          }),
        );
      }

      const api = await apiServer({ items, pageSize: 2 });
      const app = await appServer(200);

      const result = await runReport(api, app);

      expect(result.code).toBe(0);
      expect(
        api.requests.map((request) => {
          return request.continue;
        }),
      ).toEqual([null, "2", "4"]);
      expect(app.received[0].body.finishedAt).toBe("2026-12-05T03:01:00.000Z");
    });

    test("Backups it may not read fail the Job, and say which Role lets it", async () => {
      const api = await apiServer({ status: 403 });
      const app = await appServer(200);

      const result = await runReport(api, app);

      expect(result.code).toBe(1);
      expect(result.stdout).toContain(
        `Could not read the CloudNativePG backups in the namespace ${NAMESPACE} (HTTP 403: refused)`,
      );
      expect(result.stdout).toContain(
        "see that its Role and RoleBinding are there",
      );
      expect(app.received).toEqual([]);
    });

    test("a pod with no service account token fails the Job without asking anyone", async () => {
      fs.rmSync(path.join(directory, "token"));
      const api = await apiServer({ items: [] });
      const app = await appServer(200);

      const result = await runReport(api, app);

      expect(result.code).toBe(1);
      expect(result.stdout).toContain("no service account token");
      expect(api.requests).toEqual([]);
      expect(app.received).toEqual([]);
    });

    test("without the namespace and cluster the CronJob gives it, it asks nobody and fails", async () => {
      const api = await apiServer({ items: [] });
      const app = await appServer(200);

      for (const env of [
        { ONEUPTIME_BACKUP_REPORT_CLUSTER: "" },
        { ONEUPTIME_BACKUP_REPORT_NAMESPACE: "" },
        // Not a namespace's name: it would change the API's path.
        { ONEUPTIME_BACKUP_REPORT_NAMESPACE: "oneuptime/../../other" },
      ]) {
        const result = await runReport(api, app, env);

        expect(result.code).toBe(1);
        expect(result.stdout).toContain("Nothing to tell OneUptime");
      }

      expect(api.requests).toEqual([]);
      expect(app.received).toEqual([]);
    });
  });

  describe("telling the app", () => {
    test("a key the app refuses, or an app that does not answer: said, and it fails", async () => {
      const refusing = await appServer(400);

      const fromRefusing = await runCheckIn(["succeeded"], refusing);
      const fromNobody = await runCheckIn(["succeeded"], refusing, {
        APP_PORT: "1",
      });

      expect(fromRefusing.code).toBe(1);
      expect(fromRefusing.stdout).toContain(
        "OneUptime did not take being told that a backup succeeded (HTTP 400: Invalid cluster key provided).",
      );
      expect(fromNobody.code).toBe(1);
      expect(fromNobody.stdout).toContain(
        "OneUptime could not be told that a backup succeeded, at http://127.0.0.1:1/api/admin/health/backup-run",
      );
    });

    test("a redirect is not followed, so the key goes to no other address", async () => {
      const elsewhere = await appServer(200);
      const redirecting = await appServer(307, {
        location: `${elsewhere.url}/api/admin/health/backup-run`,
      });

      const result = await runCheckIn(["succeeded"], redirecting);

      expect(result.code).toBe(1);
      expect(redirecting.received).toHaveLength(1);
      expect(elsewhere.received).toEqual([]);
    });

    test("a key OneUptime ships, or none, is never sent: said, and it fails", async () => {
      const app = await appServer(200);

      for (const key of [
        "",
        " ",
        "secret",
        "please-change-this-to-a-random-value",
      ]) {
        const result = await runCheckIn(["succeeded"], app, {
          ONEUPTIME_SECRET: key,
        });

        expect(result.code).toBe(1);
        expect(result.stdout).toContain(
          "the cluster key this pod holds (oneuptimeSecret) is empty or a value OneUptime ships",
        );
      }

      expect(app.received).toEqual([]);
    });

    /*
     * #13114: OneUptime's pods read the cluster key from the file
     * ONEUPTIME_SECRET_FILE names, which wins over ONEUPTIME_SECRET
     * (#12881), and the chart mounts it in the CronJob's pod as in theirs:
     * the check-in reads the key there too.
     */
    test("with the key in the file ONEUPTIME_SECRET_FILE names, it presents that key, and says when it cannot read the file or the app refuses it", async () => {
      const app = await appServer(200);
      const file = path.join(directory, "oneuptime-secret");
      // With the line break a secret store's file ends with.
      fs.writeFileSync(file, `${SECRET}\n`);

      const read = await runCheckIn(["succeeded"], app, {
        ONEUPTIME_SECRET: "the-chart-s-own-key",
        ONEUPTIME_SECRET_FILE: file,
      });

      expect(read.code).toBe(0);
      expect(
        app.received.map((entry) => {
          return entry.clusterkey;
        }),
      ).toEqual([encodeURIComponent(SECRET)]);

      const missing = path.join(directory, "no-such-file");
      const notRead = await runCheckIn(["succeeded"], app, {
        ONEUPTIME_SECRET_FILE: missing,
      });

      expect(notRead.code).toBe(1);
      expect(notRead.stdout).toContain(
        `OneUptime was not told that a backup succeeded: the cluster key's file, ${missing} (ONEUPTIME_SECRET_FILE), could not be read (ENOENT`,
      );
      // ONEUPTIME_SECRET is not presented in its place: the app would not read it.
      expect(app.received).toHaveLength(1);

      const refusing = await appServer(400);
      const refused = await runCheckIn(["succeeded"], refusing, {
        ONEUPTIME_SECRET_FILE: file,
      });

      expect(refused.code).toBe(1);
      expect(refused.stdout).toContain(
        `A key it refuses, read from ${file} (ONEUPTIME_SECRET_FILE) as the app's pods read it, means the file holds another key than when they started: restart them, so that each reads it again (kubectl rollout restart deployment).`,
      );
    });
  });
});

describe("what it sends is what the server reads (#12904)", () => {
  const script = fs.readFileSync(SCRIPT, "utf8");
  const types = fs.readFileSync(CHECK_IN_TYPES, "utf8");

  test("the server's route", () => {
    const route = /BACKUP_SCRIPT_RUN_PATH: string = "([^"]+)"/.exec(types);

    expect(route).not.toBeNull();
    expect(script).toContain(
      `const BACKUP_CHECK_IN_PATH = "/api/admin/health${route[1]}";`,
    );
  });

  test("the source the server tells apart from npm run backup", () => {
    const source = /Kubernetes = "([^"]+)"/.exec(types);

    expect(source).not.toBeNull();
    expect(script).toContain(`const SOURCE = "${source[1]}";`);
  });
});

/*
 * The chart's CronJob runs the app image's oneuptime backup-check-in, the
 * script's port (ou-ops' backup_check_in.rs): the image is distroless, with
 * no Node.js to run the script, and puts the binary at /usr/local/bin.
 */
describe("the app's image ships the command the chart's CronJob runs", () => {
  test("the CronJob runs oneuptime backup-check-in, for CloudNativePG's backups, with no working folder", () => {
    const cronJob = fs.readFileSync(CRON_JOB, "utf8");

    expect(cronJob).not.toContain("workingDir:");
    expect(cronJob).toContain(
      'command: ["/usr/local/bin/oneuptime", "backup-check-in", "cloudnativepg"]\n',
    );
  });

  test("the image puts the oneuptime binary at /usr/local/bin", () => {
    const dockerfile = fs.readFileSync(APP_DOCKERFILE, "utf8");

    expect(dockerfile).toContain(
      "COPY --from=binary /usr/local/bin/oneuptime /usr/local/bin/oneuptime\n",
    );
  });

  test("all 17 Kubernetes docs locales use oneuptime backup-check-in instead of Node scripts", () => {
    const docsContentDir = path.join(
      REPO_ROOT,
      "packages/App/FeatureSet/Docs/Content",
    );
    const locales = fs.readdirSync(docsContentDir).sort();

    expect(locales.length).toBeGreaterThanOrEqual(17);
    for (const locale of locales) {
      const page = fs.readFileSync(
        path.join(docsContentDir, locale, "installation/kubernetes.md"),
        "utf8",
      );

      expect(page).not.toContain("backup-check-in.js");
      expect(page).toContain(
        "kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in succeeded",
      );
      expect(page).toContain(
        "                  - /usr/local/bin/oneuptime\n                  - backup-check-in\n                  - succeeded",
      );
      expect(page).toContain(
        'kubectl exec deploy/my-oneuptime-app -- oneuptime backup-check-in "$outcome"',
      );
    }
  });
});
