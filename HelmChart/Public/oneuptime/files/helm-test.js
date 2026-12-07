/*
 * `helm test <release> --logs`: is OneUptime working? Asked from inside the
 * cluster, by the pod templates/tests/test.yaml runs (#12858).
 *
 * The test used to run Tests/Scripts/status-check.sh against
 * <httpProtocol>://<host>. With the chart's default host, localhost, that is
 * the test pod itself, where nothing answers, so a healthy install failed
 * after five minutes of retries, with advice written for Docker Compose. With
 * a real host it asked the public address from inside the cluster, which a
 * load balancer often does not answer (hairpin traffic), and said nothing of
 * why OneUptime was broken when it was.
 *
 * Now it checks the release itself, and asks OneUptime what is wrong:
 *
 *   1. An app pod answers, at a Service the test adds (<release>-test-app)
 *      that also reaches app pods that are not ready: a pod that cannot reach
 *      its databases is not ready, and is the one to ask why.
 *   2. The doctor: POST /api/admin/health/doctor, with the cluster key the
 *      chart keeps in <release>-secrets, as diagnose.sh asks it from inside
 *      the app pod. The same checks as `npm run doctor` and the Admin
 *      Dashboard's OneUptime Health page: the databases, the migrations, the
 *      queues, the disks. Each finding is printed with its fix. A finding to
 *      fix fails the test. The server setup checklist's open steps (email,
 *      HTTPS, sign-ups) are listed, and do not: a new server has them all.
 *   3. The chart's ingress gateway (<release>-nginx) serves OneUptime for
 *      host: /status/ready, asked with Host: <host>, so it is the release
 *      that is checked, not DNS. With nginx.proxyProtocol.enabled the
 *      gateway takes only connections that open with the PROXY protocol,
 *      and the request opens with one that names no address (#12980).
 *   4. With testHook.external, the address people open, from inside the
 *      cluster, labelled as such.
 *
 * Every request gives up within seconds, and the waits are bounded, well
 * inside helm test's own five minutes. It exits 1 when something is marked ✗.
 *
 * It is plain Node.js, with no package, so the test image runs it as it is
 * (`node -e`). The pod hands it what to check in environment variables;
 * Tests/Ops/HelmTestHook.test.js runs it against stand-in servers.
 */

"use strict";

const fs = require("fs");
const http = require("http");
const https = require("https");
const net = require("net");

const MARKS = { ok: "✓", warn: "!", stop: "✗" };

// The doctor's route on the app, where App/Index.ts mounts AdminHealth's router.
const DOCTOR_PATH = "/api/admin/health/doctor";

// Where a finding's guide is, as `npm run doctor` links it.
const GUIDES_ORIGIN = "https://oneuptime.com";

/*
 * diagnose.sh, from OneUptime Cloud, which serves the latest one: for an
 * install that does not answer at its own /install/diagnose (#12817).
 */
const CLOUD_DIAGNOSE_URL = "https://oneuptime.com/install/diagnose";

// How long one request may take.
const REQUEST_TIMEOUT_MS = 15 * 1000;

/*
 * How long the doctor may take, in seconds: it asks every datastore, each
 * read within its deadline (#12760), so it answers within about 10 seconds;
 * the rest is room for a busy pod.
 */
const DOCTOR_TIMEOUT_SECONDS = 45;

// The most of an answer read: the doctor's answer is a few kilobytes.
const MAX_BODY_BYTES = 2 * 1024 * 1024;

const env = process.env;

const settings = {
  release: env.ONEUPTIME_TEST_RELEASE || "oneuptime",
  namespace: env.ONEUPTIME_TEST_NAMESPACE || "default",
  appUrl: trimSlash(env.ONEUPTIME_TEST_APP_URL || ""),
  gatewayUrl: trimSlash(env.ONEUPTIME_TEST_GATEWAY_URL || ""),
  /*
   * The gateway takes only connections that open with the PROXY protocol
   * (nginx.proxyProtocol.enabled, #12980): asked with a header that names
   * no address, as nginx takes it.
   */
  gatewayProxyProtocol: env.ONEUPTIME_TEST_GATEWAY_PROXY_PROTOCOL === "true",
  host: env.ONEUPTIME_TEST_HOST || "",
  openUrl: trimSlash(env.ONEUPTIME_TEST_OPEN_URL || ""),
  external: env.ONEUPTIME_TEST_EXTERNAL === "true",
  waitSeconds: positiveNumber(env.ONEUPTIME_TEST_WAIT_SECONDS, 60),
  doctorTimeoutSeconds: positiveNumber(
    env.ONEUPTIME_TEST_DOCTOR_TIMEOUT_SECONDS,
    DOCTOR_TIMEOUT_SECONDS,
  ),
  retrySeconds: positiveNumber(env.ONEUPTIME_TEST_RETRY_SECONDS, 5),
};

let problems = 0;

function trimSlash(text) {
  return String(text).replace(/\/+$/, "");
}

function positiveNumber(text, fallback) {
  const value = Number(text);
  return Number.isFinite(value) && value > 0 ? value : fallback;
}

function print(line) {
  process.stdout.write(`${line}\n`);
}

// One result: a mark, what was found, and its fix on the next line.
function report(level, message, fix) {
  if (level === "stop") {
    problems++;
  }
  print(`  ${MARKS[level]} ${message}`);
  if (fix) {
    print(`      Fix: ${fix}`);
  }
}

function sleep(seconds) {
  return new Promise((resolve) => {
    setTimeout(resolve, seconds * 1000);
  });
}

/*
 * The rule of EnvironmentConfig.isShippedSecretValue, which this pod cannot
 * import: unset or blank, "secret", or a "please-change-this" placeholder.
 * OneUptime refuses such a key from every caller (diagnose.sh holds the
 * same). Common's ClusterKeyGuard runs both over the same values, so they
 * never drift apart.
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
const keyFile = String(env.ONEUPTIME_SECRET_FILE || "").trim();
let keyFileError = "";

function readKey(file) {
  try {
    return fs.readFileSync(file, "utf8").trim();
  } catch (error) {
    keyFileError = (error && error.message) || String(error);
    return "";
  }
}

/*
 * One request that presents no key: { status, body } or { error }. A
 * redirect is not followed. With `proxyProtocol` the connection opens with
 * a PROXY protocol header that names no address ("PROXY UNKNOWN"), as a
 * load balancer's health check does.
 */
function request(url, options) {
  const given = options || {};
  const timeoutMs = given.timeoutMs || REQUEST_TIMEOUT_MS;

  return new Promise((resolve) => {
    let target;

    try {
      target = new URL(url);
    } catch (error) {
      resolve({ error: `not an address: ${url}` });
      return;
    }

    const client = target.protocol === "https:" ? https : http;
    let settled = false;
    const finish = (result) => {
      if (!settled) {
        settled = true;
        resolve(result);
      }
    };

    const outgoing = client.request(
      target,
      {
        method: given.method || "GET",
        headers: given.headers || {},
        timeout: timeoutMs,
        ...(given.proxyProtocol
          ? {
              createConnection: (connectOptions) => {
                const socket = net.connect({
                  host: connectOptions.hostname || connectOptions.host,
                  port: connectOptions.port,
                });
                socket.write("PROXY UNKNOWN\r\n");
                return socket;
              },
            }
          : {}),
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
          finish({
            status: response.statusCode,
            body: Buffer.concat(chunks).toString("utf8"),
          });
        });
        response.on("error", (error) => {
          finish({ error: errorText(error) });
        });
      },
    );

    outgoing.on("timeout", () => {
      settled = true;
      outgoing.destroy();
      resolve({
        error: `no answer within ${timeoutMs / 1000} s`,
        isTimeout: true,
      });
    });
    outgoing.on("error", (error) => {
      finish({ error: errorText(error) });
    });
    outgoing.end();
  });
}

/*
 * A fetch's answer as `request` gives one: { status, body }, { error }, or
 * { error, isTimeout } once timeoutMs have gone by. A timer, not a signal on
 * the request: ClusterKeyGuard holds the request that presents the cluster
 * key to its method, headers and redirect. A request given up on is left to
 * end with the script (process.exit, below).
 */
function answerWithin(asking, timeoutMs) {
  return new Promise((resolve) => {
    const timer = setTimeout(() => {
      resolve({
        error: `no answer within ${timeoutMs / 1000} s`,
        isTimeout: true,
      });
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

function errorText(error) {
  if (!error) {
    return "unknown error";
  }
  const code = error.code ? `${error.code}: ` : "";
  return `${code}${error.message || String(error)}`.replace(/\s+/g, " ");
}

// What an answer was, in a few words.
function answerOf(response) {
  if (!response) {
    return "no answer";
  }
  if (response.error) {
    return response.error;
  }
  return `HTTP ${response.status}`;
}

/*
 * Asks until `isDone` takes the answer, or `seconds` have gone by; says
 * every 15 s that it is still waiting. Returns the last answer.
 */
async function askUntil(ask, isDone, seconds, waitingFor) {
  const deadline = Date.now() + seconds * 1000;
  let lastSaid = Date.now();
  let response = await ask();

  while (!isDone(response) && Date.now() < deadline) {
    if (Date.now() - lastSaid >= 15 * 1000) {
      print(`    Waiting for ${waitingFor} (${answerOf(response)}).`);
      lastSaid = Date.now();
    }
    await sleep(
      Math.min(settings.retrySeconds, (deadline - Date.now()) / 1000),
    );
    response = await ask();
  }

  return response;
}

function isOk(response) {
  return Boolean(response) && response.status === 200;
}

function kubectl(command) {
  return `kubectl ${command} --namespace ${settings.namespace}`;
}

// 1. An app pod answers.
async function checkApp() {
  const url = `${settings.appUrl}/status/live`;
  const response = await askUntil(
    () => {
      return request(url);
    },
    isOk,
    settings.waitSeconds,
    `an app pod to answer at ${settings.appUrl}`,
  );

  if (isOk(response)) {
    return true;
  }

  report(
    "stop",
    `No OneUptime app pod answers at ${settings.appUrl} (${answerOf(response)}), so nothing else can be checked.`,
    `See whether one runs, and why not: ${kubectl(`get pods -l app=${settings.release}-app`)}, then ${kubectl(`describe pod -l app=${settings.release}-app`)} and ${kubectl(`logs deployment/${settings.release}-app --tail=200`)}.`,
  );
  return false;
}

// Where a finding the server answered is fixed: its fix, and the page or guide.
function serverFixOf(finding) {
  const where = finding.adminPath
    ? `${settings.openUrl}${finding.adminPath}`
    : finding.guidePath
      ? `${GUIDES_ORIGIN}${finding.guidePath}`
      : null;

  if (finding.fixSentence && where) {
    return `${finding.fixSentence} ${where}`;
  }

  return finding.fixSentence || where;
}

function oneLine(text) {
  return String(text || "")
    .replace(/\s+/g, " ")
    .trim();
}

// 2. What OneUptime says is wrong with itself. Returns how many it said to fix.
async function checkDoctor() {
  // The cluster key, as every OneUptime pod reads it: from its file, when one is named.
  const secret = keyFile ? readKey(keyFile) : process.env.ONEUPTIME_SECRET || "";
  const doctorUrl = `${settings.appUrl}${DOCTOR_PATH}`;
  let response = null;

  if (!isShippedSecretValue(secret)) {
    /*
     * Asked again only when the request did not reach a pod (one restarting,
     * say): a doctor that took too long is not asked to take that long again.
     */
    response = await askUntil(
      () => {
        /*
         * URI-encoded, as every request that presents the cluster key, and
         * following no redirect, so the key goes to no other address.
         */
        return answerWithin(
          fetch(doctorUrl, {
            method: "POST",
            redirect: "manual",
            headers: { clusterkey: encodeURIComponent(secret) },
          }),
          settings.doctorTimeoutSeconds * 1000,
        );
      },
      (answer) => {
        return !answer.error || answer.isTimeout === true;
      },
      Math.min(settings.waitSeconds, 30),
      "OneUptime to say what is wrong",
    );
  }

  if (!response && keyFileError) {
    report(
      "stop",
      `Could not ask OneUptime what is wrong: the cluster key's file, ${keyFile} (ONEUPTIME_SECRET_FILE), could not be read (${oneLine(keyFileError)}).`,
      "The chart mounts the top-level extraVolumeMounts that hold that path in this test's pod, as in OneUptime's: check that they put the file there, readable by the user OneUptime runs as, then run helm test again.",
    );
    return 1;
  }

  if (!response && keyFile) {
    report(
      "stop",
      `Could not ask OneUptime what is wrong: the cluster key in ${keyFile} (ONEUPTIME_SECRET_FILE) is empty or a value OneUptime ships, and OneUptime refuses that from every caller.`,
      `Put a long random value, such as the output of openssl rand -hex 32, where that file comes from, such as your secret store. Then restart OneUptime's pods, which read it only as they start: ${kubectl("rollout restart deployment")}, and run helm test again.`,
    );
    return 1;
  }

  if (!response) {
    report(
      "stop",
      "Could not ask OneUptime what is wrong: the cluster key (oneuptimeSecret) is empty or a value OneUptime ships, and OneUptime refuses that from every caller.",
      "Set oneuptimeSecret in your values to a long random value, such as the output of openssl rand -hex 32, or leave it empty for the chart to generate one, and run helm upgrade.",
    );
    return 1;
  }

  if (response.status === 404) {
    report(
      "warn",
      "This version of OneUptime cannot tell helm test what is wrong with it, so only its addresses were checked.",
      "Upgrade OneUptime with helm upgrade.",
    );
    return 0;
  }

  if ((response.status === 400 || response.status === 401) && keyFile) {
    report(
      "stop",
      `OneUptime did not accept the cluster key this test presents (from ${keyFile}, ONEUPTIME_SECRET_FILE, as the app pods read it), so it would not say what is wrong.`,
      `The app pods run with the key the file held when they started, and it holds another now. Restart OneUptime's pods so that each reads it again: ${kubectl("rollout restart deployment")}, then run helm test again.`,
    );
    return 1;
  }

  if (response.status === 400 || response.status === 401) {
    report(
      "stop",
      "OneUptime did not accept the cluster key this test presents (ONEUPTIME_SECRET, as the app pods are given it), so it would not say what is wrong.",
      `The app pods run with another key, as after a change to oneuptimeSecret or its Secret they were not restarted for: ${kubectl(`rollout restart deployment/${settings.release}-app`)}, then run helm test again.`,
    );
    return 1;
  }

  let answer = null;

  if (response.status === 200) {
    try {
      answer = JSON.parse(response.body);
    } catch (error) {
      answer = null;
    }
  }

  if (!answer || typeof answer !== "object") {
    report(
      "stop",
      `OneUptime could not say what is wrong with it (${answerOf(response)}).`,
      `Read the app's log: ${kubectl(`logs deployment/${settings.release}-app --tail=200`)}.`,
    );
    return 1;
  }

  const findings = Array.isArray(answer.findings) ? answer.findings : [];
  const toSetUp = [];
  const toFix = [];
  const worthALook = [];

  for (const finding of findings) {
    if (!finding || !finding.sentence) {
      continue;
    }

    /*
     * The server setup checklist's open steps: a new server has them all
     * open, and OneUptime runs without them. Listed, not failed.
     */
    if (String(finding.id || "").indexOf("setup-") === 0) {
      toSetUp.push(oneLine(finding.title || finding.id));
    } else if (finding.level === "fix") {
      toFix.push(finding);
    } else if (finding.level === "warn") {
      worthALook.push(finding);
    }
  }

  // Worst first, as the server orders them.
  for (const finding of toFix.concat(worthALook)) {
    report(
      finding.level === "fix" ? "stop" : "warn",
      `${finding.title ? `${oneLine(finding.title)}: ` : ""}${oneLine(finding.sentence)}`,
      oneLine(serverFixOf(finding)),
    );
  }

  /*
   * The checks OneUptime could not run that are no finding of their own
   * (#12759) - left out for a datastore that does not answer, whose own
   * finding says so, or for Valkey not listing its connections - grouped
   * by why. While one could not run, OneUptime's checks are not said to
   * pass: they were not all made. Worth a look; they do not fail the test.
   */
  const findingIds = findings.map((finding) => {
    return finding && finding.id;
  });
  const unchecked = [];

  for (const entry of Array.isArray(answer.unchecked) ? answer.unchecked : []) {
    if (
      !entry ||
      !entry.sentence ||
      findingIds.indexOf(`unchecked-${entry.check}`) !== -1
    ) {
      continue;
    }

    const title = oneLine(entry.title || entry.check);
    const group = unchecked.find((other) => {
      return other.sentence === entry.sentence;
    });

    if (group) {
      group.titles.push(title);
    } else {
      unchecked.push({ sentence: entry.sentence, titles: [title] });
    }
  }

  if (toFix.length === 0 && worthALook.length === 0) {
    if (unchecked.length > 0) {
      const couldNotRun = unchecked.reduce((count, group) => {
        return count + group.titles.length;
      }, 0);
      const ran = Array.isArray(answer.checked) ? answer.checked.length : 0;

      report(
        "warn",
        `Nothing wrong found in ${ran} of OneUptime's ${ran + couldNotRun} checks; ${couldNotRun} could not run.`,
      );

      for (const group of unchecked) {
        report(
          "warn",
          `${group.titles.join(", ")}: ${oneLine(group.sentence)}`,
        );
      }
    } else {
      report(
        "ok",
        "OneUptime's own checks pass: PostgreSQL, ClickHouse and Valkey answer, the migrations are applied and the queues are moving.",
      );
    }
  }

  const version = answer.version || {};

  if (version.current) {
    report("ok", `OneUptime ${oneLine(version.current)} answers.`);
  }

  if (toSetUp.length > 0) {
    report(
      "warn",
      `Still to set up on this server: ${toSetUp.join(", ")}. These do not fail helm test.`,
      settings.openUrl
        ? `Finish them on the Server Setup page: ${settings.openUrl}/admin/setup`
        : null,
    );
  }

  return toFix.length;
}

// 3. The chart's ingress gateway serves OneUptime for host.
async function checkGateway(isAppHealthy) {
  if (!settings.gatewayUrl) {
    print(
      "  - The chart's ingress gateway is off (nginx.enabled: false), so it was not checked.",
    );
    return;
  }

  const url = `${settings.gatewayUrl}/status/ready`;
  const ask = () => {
    return request(url, {
      headers: { Host: settings.host },
      proxyProtocol: settings.gatewayProxyProtocol,
    });
  };
  /*
   * A gateway that fails while OneUptime itself is broken fails because of
   * it: asked once then. Otherwise it may still be starting.
   */
  const response = isAppHealthy
    ? await askUntil(
        ask,
        isOk,
        settings.waitSeconds,
        `the ingress gateway to serve ${settings.host}`,
      )
    : await ask();

  if (isOk(response)) {
    report(
      "ok",
      `The ingress gateway ${settings.release}-nginx serves OneUptime for ${settings.host}.`,
    );
    return;
  }

  report(
    "stop",
    `The ingress gateway ${settings.release}-nginx does not serve OneUptime for ${settings.host}: ${url} answered ${answerOf(response)}.`,
    isAppHealthy
      ? `See whether it runs, and why not: ${kubectl(`get pods -l app=${settings.release}-nginx`)}, then ${kubectl(`logs deployment/${settings.release}-nginx --tail=200`)}.`
      : "Fix what OneUptime says is wrong above: the gateway answers once OneUptime is ready.",
  );
}

// 4. The address people open, from inside the cluster (testHook.external).
async function checkExternal() {
  if (!settings.external) {
    return;
  }

  const url = `${settings.openUrl}/status/ready`;
  const response = await askUntil(
    () => {
      return request(url);
    },
    isOk,
    Math.min(settings.waitSeconds, 30),
    `${settings.openUrl} to answer`,
  );

  if (isOk(response)) {
    report(
      "ok",
      `External check: ${settings.openUrl} answers from inside the cluster.`,
    );
    return;
  }

  report(
    "stop",
    `External check: ${url} does not answer from inside the cluster (${answerOf(response)}).`,
    `This asks the address people open, through whatever stands in front of OneUptime: the DNS record of ${settings.host}, a load balancer, an ingress controller, its certificate. Many load balancers do not answer a request from inside their own cluster; if ${settings.openUrl} opens from outside it, turn this check off with testHook.external: false.`,
  );
}

async function main() {
  print(
    `Checking OneUptime from inside the cluster: release ${settings.release}, namespace ${settings.namespace}.`,
  );

  if (!(await checkApp())) {
    return finish();
  }

  const toFix = await checkDoctor();
  await checkGateway(toFix === 0);
  await checkExternal();

  return finish();
}

/*
 * The next step after a failed test, as the install notes (NOTES.txt) give
 * it (#13103): diagnose.sh, downloaded from this OneUptime, which serves the
 * one of its own release at /install/diagnose, and run against this release.
 * Never a page on GitHub's main branch, which describes main's script and
 * which an air-gapped cluster's operator may not reach.
 */
function nextStepLines() {
  const run = `  bash diagnose.sh --namespace ${settings.namespace} --release ${settings.release}`;
  const logs = "Add --logs for the errors each pod logged in the last hour.";
  const says =
    "For more, run diagnose.sh: it checks the pods, the databases, the address people open and the logs with your kubectl, and says what to fix.";

  // The chart always names the address; this is for a pod given none.
  if (!settings.openUrl) {
    return [
      says,
      "",
      `  curl -fsSL ${CLOUD_DIAGNOSE_URL} -o diagnose.sh`,
      run,
      "",
      logs,
    ];
  }

  return [
    `${says} OneUptime serves the one of this release:`,
    "",
    `  curl -fsSL ${settings.openUrl}/install/diagnose -o diagnose.sh`,
    run,
    "",
    `While OneUptime does not answer, download it from ${CLOUD_DIAGNOSE_URL} instead. ${logs}`,
  ];
}

function finish() {
  print("");
  if (problems === 0) {
    print("OneUptime passed helm test.");
    return 0;
  }
  const [says, ...commands] = nextStepLines();
  print(
    `helm test found ${problems} problem${problems === 1 ? "" : "s"}, each with its fix above. ${says}`,
  );
  for (const line of commands) {
    print(line);
  }
  return 1;
}

/*
 * process.exit rather than exitCode: a doctor's request given up on
 * (answerWithin) would otherwise hold the pod until the app answered it.
 */
main().then(
  (code) => {
    process.exit(code);
  },
  (error) => {
    print(`helm test could not finish: ${errorText(error)}`);
    process.exit(1);
  },
);
