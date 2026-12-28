/*
 * Tells OneUptime that a backup finished, so the Backups item of the Admin
 * Dashboard's Server Setup page measures a Kubernetes install's backups -
 * done, failing, or out of date once none has finished for 7 days - rather
 * than taking an admin's word that the server is backed up, for good, even
 * once the backups stop (#12904). OneUptime cannot see the snapshots or
 * dumps a Kubernetes install makes; this tells it.
 *
 * It is plain Node.js, with no package, in the app's image
 * (/usr/src/app/scripts), so it runs wherever the app's image does:
 *
 *   node scripts/backup-check-in.js succeeded|failed [--finished-at <time>] [--size-bytes <bytes>]
 *
 *     says how a backup went that any tool made: run in the app's pod once
 *     the backup has finished, with kubectl exec or from a Velero hook
 *     (docs: installation/kubernetes, "Tell OneUptime about your backups").
 *     --finished-at says when it finished, as an ISO time, when that was
 *     not just now; --size-bytes how big it is.
 *
 *   node scripts/backup-check-in.js cloudnativepg
 *
 *     says how the newest CloudNativePG backup of the release went: the
 *     chart's CronJob (templates/postgresql-cnpg-backup-report.yaml) runs it
 *     every hour. It lists the Backups (backups.postgresql.cnpg.io) of the
 *     namespace ONEUPTIME_BACKUP_REPORT_NAMESPACE, as the pod's service
 *     account, which may only get and list them, and keeps those of the
 *     cluster ONEUPTIME_BACKUP_REPORT_CLUSTER. The newest decides:
 *     "completed" is a backup that succeeded, "failed" one that failed.
 *     While it is still pending or running, or when there is none yet,
 *     nothing is sent: a later run sends it. It is dated when it finished
 *     (status.stoppedAt), so the same backup told again an hour later does
 *     not look new, and once the backups stop the item goes out of date; a
 *     failed one that never stopped is dated when it started.
 *     ONEUPTIME_BACKUP_REPORT_API_URL and
 *     ONEUPTIME_BACKUP_REPORT_SERVICE_ACCOUNT_DIR stand in for the cluster's
 *     API server and the pod's service account where it runs elsewhere.
 *
 * Either way it posts { succeeded, finishedAt, sizeInBytes, source:
 * "kubernetes" } to POST /api/admin/health/backup-run, as `npm run backup`
 * reports its runs on Docker Compose (Scripts/Install/BackupScriptRun.js):
 * to the app's own address - its Service, as the chart names it to every
 * pod (SERVER_APP_HOSTNAME, APP_PORT), or else the app in its own pod - with
 * the key the pod holds (ONEUPTIME_SECRET, or the file ONEUPTIME_SECRET_FILE
 * names, as the app reads it: #13114), URI-encoded as the app presents
 * and compares its own, and never a key OneUptime ships, which it refuses
 * from every caller. A redirect is not followed. ClusterKeyGuard holds it to
 * that (CLUSTER_KEY_ROUTE_TOOL_CALLERS); App's
 * Tests/ClusterKey/ClusterKeyToolsOverHttp runs it against the app's own
 * check of the key, and Tests/Ops/BackupCheckIn runs it as the CronJob and
 * a backup tool do.
 *
 * It exits 0 once OneUptime was told, or when there was nothing to tell yet,
 * and 1 when it was not told, so a failed Job or hook says so.
 */

"use strict";

const fs = require("fs");
const http = require("http");
const https = require("https");

// Where the app takes it: BACKUP_SCRIPT_RUN_PATH of Common/Types/Backup/BackupScriptRun, under /api/admin/health.
const BACKUP_CHECK_IN_PATH = "/api/admin/health/backup-run";

// What made the backups, as the server tells them apart from `npm run backup`'s: BackupScriptRunSource.Kubernetes.
const SOURCE = "kubernetes";

/*
 * The app: its Service, as the chart names it to every pod (the CronJob's
 * and the app's own), or else the app itself, in its own pod.
 */
const appHost = process.env.SERVER_APP_HOSTNAME || "127.0.0.1";
const appPort = process.env.APP_PORT || process.env.PORT || "3002";
const checkInUrl = "http://" + appHost + ":" + appPort + BACKUP_CHECK_IN_PATH;

// The phases of a CloudNativePG Backup that say how it ended.
const SUCCEEDED_PHASE = "completed";
const FAILED_PHASE = "failed";

const SERVICE_ACCOUNT_DIR = "/var/run/secrets/kubernetes.io/serviceaccount";

// How long one request may take.
const REQUEST_TIMEOUT_MS = 30 * 1000;

// Backups listed per request: they pile up, a snapshot a day, until deleted.
const PAGE_SIZE = 500;

// The most of an answer read: a page of Backups is a few megabytes at most.
const MAX_BODY_BYTES = 32 * 1024 * 1024;

// A namespace's name, as Kubernetes allows it: it goes into the API's path as it is.
const NAMESPACE_NAME = /^[a-z0-9]([-a-z0-9]*[a-z0-9])?$/;

const USAGE =
  "Say how the backup went: node scripts/backup-check-in.js succeeded, or failed, once it has finished. Add --finished-at 2026-12-04T03:00:00Z when it finished earlier, and --size-bytes <bytes> to say how big it is. node scripts/backup-check-in.js cloudnativepg tells OneUptime about the newest CloudNativePG backup instead.";

/*
 * EnvironmentConfig.isShippedSecretValue, which this script cannot import:
 * unset or blank, "secret", or a "please-change-this" placeholder. OneUptime
 * refuses such a key from every caller (#7588); ClusterKeyGuard runs this
 * copy beside the original.
 */
const isShippedSecretValue = (value) => {
  const trimmed = String(value || "").trim();
  return (
    trimmed === "" ||
    trimmed === "secret" ||
    trimmed.indexOf("please-change-this") !== -1
  );
};

const errorText = (error) => {
  if (!error) {
    return "unknown error";
  }

  const message = error.message || String(error);
  // Node's messages often start with their code already.
  const code =
    error.code && message.indexOf(String(error.code)) !== 0
      ? `${error.code}: `
      : "";

  return `${code}${message}`.replace(/\s+/g, " ");
};

/*
 * The cluster key's file, as OneUptime reads the key (#12881,
 * Common/Server/Utils/SecretFiles.ts): the file ONEUPTIME_SECRET_FILE names,
 * which wins over ONEUPTIME_SECRET - in the app's pod, and in the chart's
 * CronJob, which mounts it as the app's pods when the top-level extraEnv
 * sets it (#13114). readKey reads it without the spaces and line breaks
 * around it, and keeps why it could not.
 */
const keyFile = String(process.env.ONEUPTIME_SECRET_FILE || "").trim();
let keyFileError = "";
const readKey = (file) => {
  try {
    return fs.readFileSync(file, "utf8").trim();
  } catch (error) {
    keyFileError = errorText(error);
    return "";
  }
};

/*
 * One request: { status, json } or { error }. options.body, when given, goes
 * as JSON. Node's http and https follow no redirect, so neither the key nor
 * the service account's token goes to any other address; it waits
 * REQUEST_TIMEOUT_MS at most.
 */
const defaultRequest = (url, options) => {
  return new Promise((resolve) => {
    let settled = false;
    const finish = (answer) => {
      if (!settled) {
        settled = true;
        resolve(answer);
      }
    };

    let request;

    try {
      const client = url.indexOf("https:") === 0 ? https : http;
      const body =
        options.body === undefined ? null : JSON.stringify(options.body);
      const headers = Object.assign(
        body === null
          ? {}
          : {
              "Content-Type": "application/json",
              "Content-Length": Buffer.byteLength(body),
            },
        options.headers || {},
      );

      request = client.request(
        url,
        {
          method: options.method || "GET",
          headers: headers,
          timeout: REQUEST_TIMEOUT_MS,
          ca: options.ca,
        },
        (response) => {
          const chunks = [];
          let size = 0;

          response.on("data", (chunk) => {
            size += chunk.length;

            if (size <= MAX_BODY_BYTES) {
              chunks.push(chunk);
            }
          });
          response.on("end", () => {
            let json = null;

            try {
              json = JSON.parse(Buffer.concat(chunks).toString("utf8"));
            } catch (_error) {
              json = null;
            }

            finish({ status: response.statusCode, json: json });
          });
          response.on("error", (error) => {
            finish({ error: errorText(error) });
          });
        },
      );

      request.on("timeout", () => {
        finish({ error: `no answer within ${REQUEST_TIMEOUT_MS / 1000} s` });
        request.destroy();
      });
      request.on("error", (error) => {
        finish({ error: errorText(error) });
      });
      request.end(body === null ? undefined : body);
    } catch (error) {
      finish({ error: errorText(error) });
    }
  });
};

// What an answer was, in a few words, with the message a refusal carries.
const answerOf = (answer) => {
  if (!answer) {
    return "no answer";
  }

  if (answer.error) {
    return answer.error;
  }

  const message =
    answer.json && typeof answer.json.message === "string"
      ? answer.json.message
      : "";

  return message
    ? `HTTP ${answer.status}: ${message}`
    : `HTTP ${answer.status}`;
};

const timeOf = (text) => {
  const time = typeof text === "string" ? Date.parse(text) : NaN;
  return Number.isNaN(time) ? null : time;
};

/*
 * What a backup tool says of its backup: { checkIn, what }, or { line }
 * that says what is wrong with what it said.
 */
const checkInOfArguments = (argv) => {
  const outcome = String(argv[0] || "");

  if (outcome !== "succeeded" && outcome !== "failed") {
    return { line: USAGE };
  }

  const options = {};
  const rest = argv.slice(1);

  for (let index = 0; index < rest.length; index++) {
    const argument = String(rest[index]);
    const equals = argument.indexOf("=");
    const name = equals === -1 ? argument : argument.slice(0, equals);

    if (name !== "--finished-at" && name !== "--size-bytes") {
      return { line: USAGE };
    }

    if (equals !== -1) {
      options[name] = argument.slice(equals + 1);
    } else {
      index++;
      options[name] = rest[index] === undefined ? "" : String(rest[index]);
    }
  }

  const checkIn = { succeeded: outcome === "succeeded" };

  if (options["--finished-at"] !== undefined) {
    const time = timeOf(options["--finished-at"]);

    if (time === null) {
      return {
        line: `--finished-at takes the time the backup finished, such as 2026-12-04T03:00:00Z, not "${options["--finished-at"]}".`,
      };
    }

    checkIn.finishedAt = new Date(time).toISOString();
  }

  if (options["--size-bytes"] !== undefined) {
    if (!/^\d+$/.test(options["--size-bytes"])) {
      return {
        line: `--size-bytes takes the size of the backup in bytes, a whole number, not "${options["--size-bytes"]}".`,
      };
    }

    checkIn.sizeInBytes = parseInt(options["--size-bytes"], 10);
  }

  checkIn.source = SOURCE;

  return {
    checkIn: checkIn,
    what: `a backup ${outcome}${checkIn.finishedAt ? ` at ${checkIn.finishedAt}` : ""}`,
  };
};

// The API server, as every pod is told it (an IPv6 address in brackets).
const apiServerUrl = () => {
  const host = process.env.KUBERNETES_SERVICE_HOST;
  const port = process.env.KUBERNETES_SERVICE_PORT || "443";

  if (!host) {
    return "https://kubernetes.default.svc";
  }

  return `https://${host.indexOf(":") === -1 ? host : `[${host}]`}:${port}`;
};

/*
 * Every Backup in the namespace, a page at a time: { items } or { error,
 * status }. The service account may get and list Backups, and nothing else.
 */
const listBackups = async (request, namespace) => {
  const apiUrl = String(
    process.env.ONEUPTIME_BACKUP_REPORT_API_URL || apiServerUrl(),
  ).replace(/\/+$/, "");
  const serviceAccountDir =
    process.env.ONEUPTIME_BACKUP_REPORT_SERVICE_ACCOUNT_DIR ||
    SERVICE_ACCOUNT_DIR;
  let token;
  let ca;

  try {
    token = fs.readFileSync(`${serviceAccountDir}/token`, "utf8").trim();
    ca = fs.readFileSync(`${serviceAccountDir}/ca.crt`, "utf8");
  } catch (error) {
    return {
      error: `the pod has no service account token to read them with (${errorText(error)})`,
    };
  }

  const items = [];
  let next = "";

  do {
    const query = new URLSearchParams({ limit: String(PAGE_SIZE) });

    if (next) {
      query.set("continue", next);
    }

    const answer = await request(
      `${apiUrl}/apis/postgresql.cnpg.io/v1/namespaces/${namespace}/backups?${query.toString()}`,
      {
        headers: {
          Authorization: `Bearer ${token}`,
          Accept: "application/json",
        },
        ca: ca,
      },
    );

    if (answer.error || answer.status !== 200) {
      return { error: answerOf(answer), status: answer.status };
    }

    if (!answer.json || !Array.isArray(answer.json.items)) {
      return { error: "the API server's answer is not a list of Backups" };
    }

    for (const item of answer.json.items) {
      items.push(item);
    }

    next = (answer.json.metadata && answer.json.metadata.continue) || "";
  } while (next);

  return { items: items };
};

// The newest of a cluster's Backups, or null.
const newestBackupOf = (items, cluster) => {
  const ofCluster = items.filter((item) => {
    return ((item && item.spec && item.spec.cluster) || {}).name === cluster;
  });

  ofCluster.sort((a, b) => {
    const byTime =
      (timeOf((b.metadata || {}).creationTimestamp) || 0) -
      (timeOf((a.metadata || {}).creationTimestamp) || 0);

    if (byTime !== 0) {
      return byTime;
    }

    // A ScheduledBackup names each Backup after the time it made it.
    return String((b.metadata || {}).name).localeCompare(
      String((a.metadata || {}).name),
    );
  });

  return ofCluster[0] || null;
};

/*
 * When a Backup finished, as an ISO time: status.stoppedAt, which
 * CloudNativePG sets on a backup that completed. A failed one may have
 * none: then when it started, so that the same failure, told again, keeps
 * its day. Null when the Backup holds no time at all.
 */
const finishedAtOf = (backup) => {
  const status = backup.status || {};
  const metadata = backup.metadata || {};

  for (const candidate of [
    status.stoppedAt,
    status.startedAt,
    metadata.creationTimestamp,
  ]) {
    const time = timeOf(candidate);

    if (time !== null) {
      return new Date(time).toISOString();
    }
  }

  return null;
};

/*
 * How the newest CloudNativePG backup of the release went: { checkIn, what },
 * or { line, code } when there is nothing to tell (0) or it could not be read
 * (1).
 */
const cloudNativePgCheckIn = async (request) => {
  const namespace = process.env.ONEUPTIME_BACKUP_REPORT_NAMESPACE || "";
  const cluster = process.env.ONEUPTIME_BACKUP_REPORT_CLUSTER || "";

  if (!NAMESPACE_NAME.test(namespace) || !cluster) {
    return {
      line: "Nothing to tell OneUptime: ONEUPTIME_BACKUP_REPORT_NAMESPACE and ONEUPTIME_BACKUP_REPORT_CLUSTER say whose CloudNativePG backups to read, as the chart's CronJob sets them.",
      code: 1,
    };
  }

  const listed = await listBackups(request, namespace);

  if (listed.error) {
    const why =
      listed.status === 401 || listed.status === 403
        ? " The CronJob's service account may get and list backups.postgresql.cnpg.io in this namespace: see that its Role and RoleBinding are there."
        : listed.status === 404
          ? " The API server does not serve CloudNativePG's Backups: see that the CloudNativePG operator runs."
          : "";

    return {
      line: `Could not read the CloudNativePG backups in the namespace ${namespace} (${listed.error}), so OneUptime was not told about them.${why}`,
      code: 1,
    };
  }

  const backup = newestBackupOf(listed.items, cluster);

  if (!backup) {
    return {
      line: `The CloudNativePG cluster ${cluster} has no backup yet, so there is nothing to tell OneUptime. The next run looks again.`,
      code: 0,
    };
  }

  const name = (backup.metadata || {}).name || "(no name)";
  const phase = String((backup.status || {}).phase || "");

  if (phase !== SUCCEEDED_PHASE && phase !== FAILED_PHASE) {
    return {
      line: `The newest backup of ${cluster}, ${name}, is ${phase || "pending"}, so it is not told yet. The next run tells it once it has ended.`,
      code: 0,
    };
  }

  const checkIn = { succeeded: phase === SUCCEEDED_PHASE };
  const finishedAt = finishedAtOf(backup);

  if (finishedAt) {
    checkIn.finishedAt = finishedAt;
  }

  checkIn.source = SOURCE;

  return {
    checkIn: checkIn,
    what: `the newest backup of ${cluster}, ${name}, ${phase}${finishedAt ? ` at ${finishedAt}` : ""}`,
  };
};

// What the app's answer says: the line to print, and the exit code.
const describeAnswer = (answer, what) => {
  if (answer && answer.status === 200) {
    return {
      line: `OneUptime was told that ${what}. The Backups item of the Admin Dashboard's Server Setup page shows it.`,
      code: 0,
    };
  }

  if (answer && answer.status >= 400 && answer.status < 500 && keyFile) {
    return {
      line: `OneUptime did not take being told that ${what} (${answerOf(answer)}). A key it refuses, read from ${keyFile} (ONEUPTIME_SECRET_FILE) as the app's pods read it, means the file holds another key than when they started: restart them, so that each reads it again (kubectl rollout restart deployment).`,
      code: 1,
    };
  }

  if (answer && answer.status >= 400 && answer.status < 500) {
    return {
      line: `OneUptime did not take being told that ${what} (${answerOf(answer)}). A key it refuses means this pod and the app's read different values of oneuptimeSecret: see that they read the same Secret.`,
      code: 1,
    };
  }

  return {
    line: `OneUptime could not be told that ${what}, at ${checkInUrl} (${answerOf(answer)}). See that the app's pods run: kubectl get pods.`,
    code: 1,
  };
};

/*
 * Tells the app, and prints what happened: 0 when it was told or there was
 * nothing to tell yet, 1 when it was not told.
 */
const run = async (given) => {
  const argv = given.argv || [];
  const print = given.print || console.log;
  const request = given.request || defaultRequest;
  const secret = keyFile
    ? readKey(keyFile)
    : process.env.ONEUPTIME_SECRET || "";

  const decided =
    argv[0] === "cloudnativepg"
      ? await cloudNativePgCheckIn(request)
      : checkInOfArguments(argv);

  if (!decided.checkIn) {
    print(decided.line);
    return decided.code === undefined ? 1 : decided.code;
  }

  const checkIn = decided.checkIn;

  if (!isShippedSecretValue(secret)) {
    /*
     * A POST, as every request that presents the cluster key, and the key
     * URI-encoded, as the app presents its own and compares what it is
     * sent (ClusterKeyAuthorization.getClusterKey). The body says only how
     * the backup went.
     */
    const answer = await request(checkInUrl, {
      method: "POST",
      headers: { clusterkey: encodeURIComponent(secret) },
      body: checkIn,
    });
    const said = describeAnswer(answer, decided.what);

    print(said.line);

    return said.code;
  }

  if (keyFileError) {
    print(
      `OneUptime was not told that ${decided.what}: the cluster key's file, ${keyFile} (ONEUPTIME_SECRET_FILE), could not be read (${keyFileError}). Check that the top-level extraVolumeMounts that hold that path put it there in this pod, readable by the user OneUptime runs as.`,
    );

    return 1;
  }

  if (keyFile) {
    print(
      `OneUptime was not told that ${decided.what}: the cluster key in ${keyFile} (ONEUPTIME_SECRET_FILE) is empty or a value OneUptime ships, and OneUptime refuses that from every caller. Put a long random value where that file comes from, such as your secret store, then restart OneUptime's pods, which read it only as they start: kubectl rollout restart deployment.`,
    );

    return 1;
  }

  print(
    `OneUptime was not told that ${decided.what}: the cluster key this pod holds (oneuptimeSecret) is empty or a value OneUptime ships, and OneUptime refuses that from every caller. Set oneuptimeSecret to a long random value, or leave it empty for the chart to make one, and run helm upgrade.`,
  );

  return 1;
};

run({ argv: process.argv.slice(2) })
  .then((code) => {
    process.exit(code);
  })
  .catch((error) => {
    console.log(`OneUptime was not told about the backup: ${errorText(error)}`);
    process.exit(1);
  });
