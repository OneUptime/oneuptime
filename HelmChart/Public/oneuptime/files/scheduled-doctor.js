/*
 * The chart's scheduled doctor (templates/doctor-cron-job.yaml, #12820):
 * what OneUptime cannot see of itself, seen from the cluster, on OneUptime
 * Health.
 *
 * OneUptime checks itself: its databases, migrations, queues and disks. It
 * cannot see one of its own pods that keeps crashing, waits for a node,
 * cannot pull its image or never gets ready, nor an upgrade whose rollout or
 * migrate Job stalled while the old pods keep serving. diagnose.sh sees
 * those, when someone runs it. This runs it on a schedule and tells
 * OneUptime Health what it found: the page lists it under "Seen from the
 * cluster", with when it came, and master admins are told of a new finding
 * to fix, once.
 *
 *   1. It downloads diagnose.sh from the app, which serves the release's own
 *      at /install/diagnose.
 *   2. It runs it with --scheduled --json: the checks this pod's Role lets it
 *      make - the pods, events, Jobs, Deployments, ReplicaSets,
 *      PersistentVolumeClaims and HorizontalPodAutoscalers of the release's
 *      namespace, read-only: no Secret, no exec, no log - as one JSON
 *      document (Scripts/Install/DoctorReport.schema.json in the
 *      repository).
 *   3. It posts that report, with how often it runs and without where it ran,
 *      to the app's POST /api/admin/health/host-checks, with the cluster key
 *      every OneUptime pod is given. OneUptime keeps each finding to fix or
 *      worth a look, without its details.
 *
 * It is plain Node.js, with no package, so the CronJob runs it as it is
 * (`node -e`) on the Runner image, which has the bash and kubectl diagnose.sh
 * runs with. It exits 1 when OneUptime Health was not told, so the Job says
 * it failed. Tests/Ops/HelmScheduledDoctor.test.js runs it against a
 * stand-in app.
 */

"use strict";

const childProcess = require("child_process");
const fs = require("fs");
const os = require("os");
const path = require("path");

const MARKS = { ok: "✓", stop: "✗" };

// Where the app serves the release's own diagnose.sh (Common/Types/InstallScripts).
const DIAGNOSE_PATH = "/install/diagnose";

// What the report is posted to, where App/Index.ts mounts AdminHealth's router.
const HOST_CHECKS_PATH = "/api/admin/health/host-checks";

// The checks this pod's Role lets diagnose.sh make, as one JSON document, whatever they find.
const DIAGNOSE_OPTIONS = ["--scheduled", "--json", "--exit-zero"];

// How long one request may take.
const REQUEST_TIMEOUT_MS = 30 * 1000;

// How long diagnose.sh may take: seconds of kubectl reads, more on a busy API server.
const DIAGNOSE_TIMEOUT_MS = 5 * 60 * 1000;

// The most of diagnose.sh's output read: its report is a few kilobytes.
const MAX_OUTPUT_BYTES = 8 * 1024 * 1024;

// How often a schedule may run, in minutes, as OneUptime takes it.
const EVERY_MINUTES = [5, 10, 15, 30, 60];

const env = process.env;

const settings = {
  appUrl: trimSlash(env.ONEUPTIME_DOCTOR_APP_URL || ""),
  namespace: env.ONEUPTIME_DOCTOR_NAMESPACE || "",
  release: env.ONEUPTIME_DOCTOR_RELEASE || "",
  everyMinutes: everyMinutesOf(env.ONEUPTIME_DOCTOR_EVERY_MINUTES),
};

function trimSlash(text) {
  return String(text).replace(/\/+$/, "");
}

function everyMinutesOf(text) {
  const value = Number(text);
  return EVERY_MINUTES.indexOf(value) === -1 ? 15 : value;
}

function print(line) {
  process.stdout.write(`${line}\n`);
}

function errorText(error) {
  if (!error) {
    return "unknown error";
  }
  const code = error.code ? `${error.code}: ` : "";
  return `${code}${error.message || String(error)}`.replace(/\s+/g, " ");
}

function kubectl(command) {
  return `kubectl ${command} --namespace ${settings.namespace}`;
}

/*
 * The rule of EnvironmentConfig.isShippedSecretValue, which this pod cannot
 * import: unset or blank, "secret", or a "please-change-this" placeholder.
 * OneUptime refuses such a key from every caller. Common's ClusterKeyGuard
 * runs both over the same values, so they never drift apart.
 */
const isShippedSecretValue = (value) => {
  const trimmed = String(value || "").trim();
  return (
    trimmed === "" ||
    trimmed === "secret" ||
    trimmed.indexOf("please-change-this") !== -1
  );
};

/*
 * The cluster key's file, as OneUptime's pods read the key (#12881,
 * Common/Server/Utils/SecretFiles.ts): the file ONEUPTIME_SECRET_FILE names,
 * which wins over ONEUPTIME_SECRET. The chart mounts it here as in their pods
 * when the top-level extraEnv sets it (#13114). readKey reads it without the
 * spaces and line breaks around it, and keeps why it could not.
 */
const keyFile = String(process.env.ONEUPTIME_SECRET_FILE || "").trim();
let keyFileError = "";

function readKey(file) {
  try {
    return fs.readFileSync(file, "utf8").trim();
  } catch (error) {
    // Its message, which starts with its code: ENOENT, EACCES.
    keyFileError = ((error && error.message) || String(error)).replace(
      /\s+/g,
      " ",
    );
    return "";
  }
}

/*
 * A fetch's answer: { status, body }, or { error } once timeoutMs have gone
 * by or it failed. A timer, not a signal on the request: ClusterKeyGuard
 * holds the request that presents the cluster key to its method, headers,
 * redirect and body. A request given up on is left to end with the script
 * (process.exit, below).
 */
function answerWithin(asking, timeoutMs) {
  return new Promise((resolve) => {
    const timer = setTimeout(() => {
      resolve({ error: `no answer within ${timeoutMs / 1000} s` });
    }, timeoutMs);

    asking
      .then((response) => {
        return response.text().then((body) => {
          return { status: response.status, body: body };
        });
      })
      .then(
        (answer) => {
          clearTimeout(timer);
          resolve(answer);
        },
        (error) => {
          clearTimeout(timer);
          // fetch says why in its error's cause: ECONNREFUSED, for one.
          resolve({ error: errorText((error && error.cause) || error) });
        },
      );
  });
}

function answerOf(response) {
  return response.error ? response.error : `HTTP ${response.status}`;
}

// 1. The release's own diagnose.sh, written to `file`: null, or why it is not.
async function downloadDiagnose(file) {
  const url = `${settings.appUrl}${DIAGNOSE_PATH}`;
  const response = await answerWithin(fetch(url), REQUEST_TIMEOUT_MS);

  if (response.status !== 200 || !response.body) {
    return {
      problem: `Could not download diagnose.sh from OneUptime at ${url} (${answerOf(response)}), so the cluster was not checked.`,
      fix: `The app serves it: see whether an app pod runs, and why not: ${kubectl(`get pods -l app=${settings.release}-app`)}.`,
    };
  }

  fs.writeFileSync(file, response.body);
  return null;
}

// The last line a program wrote to its standard error, for a person.
function lastLineOf(text) {
  const lines = String(text || "")
    .split("\n")
    .map((line) => {
      return line.trim();
    })
    .filter(Boolean);

  return lines.length > 0 ? lines[lines.length - 1].slice(0, 300) : "";
}

// 2. What diagnose.sh found: { report }, or why it found nothing.
function runDiagnose(file) {
  const run = childProcess.spawnSync(
    "bash",
    [file]
      .concat(DIAGNOSE_OPTIONS)
      .concat(["-n", settings.namespace, "-r", settings.release]),
    {
      encoding: "utf8",
      timeout: DIAGNOSE_TIMEOUT_MS,
      maxBuffer: MAX_OUTPUT_BYTES,
    },
  );
  let report = null;

  try {
    report = JSON.parse(run.stdout || "");
  } catch (error) {
    report = null;
  }

  if (
    !report ||
    report.schemaVersion !== 1 ||
    report.tool !== "diagnose-sh" ||
    !Array.isArray(report.findings)
  ) {
    const said = run.error
      ? errorText(run.error)
      : lastLineOf(run.stderr) || `it exited ${run.status}`;

    return {
      problem: `diagnose.sh printed no report (${said}), so the cluster was not checked.`,
      fix: "An app of an older OneUptime than this chart serves a diagnose.sh without --scheduled: upgrade OneUptime with helm upgrade.",
    };
  }

  return { report: report };
}

// What is sent: how often this runs, and the report, without where it ran.
function bodyOf(report) {
  return {
    everyMinutes: settings.everyMinutes,
    report: Object.assign({}, report, {
      target: {
        kind: "kubernetes",
        context: null,
        namespace: null,
        release: null,
        folder: null,
        host: null,
      },
    }),
  };
}

// 3. OneUptime's answer to the report, or null when it was not asked.
async function tellOneUptime(report) {
  // The cluster key, as every OneUptime pod reads it: from its file, when one is named.
  const secret = keyFile ? readKey(keyFile) : process.env.ONEUPTIME_SECRET || "";
  const hostChecksUrl = `${settings.appUrl}${HOST_CHECKS_PATH}`;
  // JSON: fetch names its type from the Blob's.
  const body = new Blob([JSON.stringify(bodyOf(report))], {
    type: "application/json",
  });

  if (!isShippedSecretValue(secret)) {
    /*
     * URI-encoded, as every request that presents the cluster key, and
     * following no redirect, so the key goes to no other address.
     */
    return await answerWithin(
      fetch(hostChecksUrl, {
        method: "POST",
        redirect: "manual",
        headers: { clusterkey: encodeURIComponent(secret) },
        body: body,
      }),
      REQUEST_TIMEOUT_MS,
    );
  }

  return null;
}

// Why OneUptime Health was not told, and what to do, from its answer.
function problemOf(response) {
  if (!response && keyFileError) {
    return {
      problem: `OneUptime Health was not told what the cluster's doctor found: the cluster key's file, ${keyFile} (ONEUPTIME_SECRET_FILE), could not be read (${keyFileError}).`,
      fix: "The chart mounts the top-level extraVolumeMounts that hold that path in the doctor's pod, as in OneUptime's: check that they put the file there, readable by the user OneUptime runs as.",
    };
  }

  if (!response && keyFile) {
    return {
      problem: `OneUptime Health was not told what the cluster's doctor found: the cluster key in ${keyFile} (ONEUPTIME_SECRET_FILE) is empty or a value OneUptime ships, and OneUptime refuses that from every caller.`,
      fix: `Put a long random value, such as the output of openssl rand -hex 32, where that file comes from, such as your secret store. Then restart OneUptime's pods, which read it only as they start: ${kubectl("rollout restart deployment")}.`,
    };
  }

  if (!response) {
    return {
      problem:
        "OneUptime Health was not told what the cluster's doctor found: the cluster key (oneuptimeSecret) is empty or a value OneUptime ships, and OneUptime refuses that from every caller.",
      fix: "Set oneuptimeSecret in your values to a long random value, such as the output of openssl rand -hex 32, or leave it empty for the chart to generate one, and run helm upgrade.",
    };
  }

  if (response.status === 404) {
    return {
      problem:
        "This OneUptime does not take the doctor's reports yet, so OneUptime Health does not show what the cluster's doctor sees.",
      fix: "Upgrade OneUptime with helm upgrade, or turn the doctor off with doctor.schedule.enabled: false.",
    };
  }

  if ((response.status === 400 || response.status === 401) && keyFile) {
    return {
      problem: `OneUptime did not take the report (HTTP ${response.status}): it did not accept the cluster key this pod read from ${keyFile} (ONEUPTIME_SECRET_FILE), as the app pods read it, so OneUptime Health was not told what the cluster's doctor found.`,
      fix: `The app pods run with the key the file held when they started, and it holds another now. Restart OneUptime's pods so that each reads it again: ${kubectl("rollout restart deployment")}.`,
    };
  }

  if (response.status === 400 || response.status === 401) {
    return {
      problem: `OneUptime did not take the report (HTTP ${response.status}): it did not accept the cluster key this pod presents, so OneUptime Health was not told what the cluster's doctor found.`,
      fix: `The app pods run with another key, as after a change to oneuptimeSecret or its Secret they were not restarted for: ${kubectl(`rollout restart deployment/${settings.release}-app`)}.`,
    };
  }

  return {
    problem: `OneUptime did not take the report (${answerOf(response)}), so OneUptime Health was not told what the cluster's doctor found.`,
    fix: `See whether an app pod runs, and why not: ${kubectl(`get pods -l app=${settings.release}-app`)}.`,
  };
}

function stop(said) {
  print(`  ${MARKS.stop} ${said.problem}`);
  print(`      Fix: ${said.fix}`);
  return 1;
}

async function main() {
  print(
    `Checking the cluster for OneUptime Health: release ${settings.release}, namespace ${settings.namespace}, every ${settings.everyMinutes} minutes.`,
  );

  const folder = fs.mkdtempSync(path.join(os.tmpdir(), "oneuptime-doctor-"));

  try {
    const file = path.join(folder, "diagnose.sh");
    const notDownloaded = await downloadDiagnose(file);

    if (notDownloaded) {
      return stop(notDownloaded);
    }

    const checked = runDiagnose(file);

    if (!checked.report) {
      return stop(checked);
    }

    print(`  ${MARKS.ok} Checked: ${checked.report.summary}`);

    const response = await tellOneUptime(checked.report);

    if (!response || response.status !== 200) {
      return stop(problemOf(response));
    }

    print(
      `  ${MARKS.ok} OneUptime Health was told what the cluster's doctor found, and lists it under Seen from the cluster.`,
    );
    return 0;
  } finally {
    fs.rmSync(folder, { recursive: true, force: true });
  }
}

/*
 * process.exit rather than exitCode: a request given up on (answerWithin)
 * would otherwise hold the pod until the app answered it.
 */
main().then(
  (code) => {
    process.exit(code);
  },
  (error) => {
    print(`The cluster's doctor could not finish: ${errorText(error)}`);
    process.exit(1);
  },
);
