// Tells OneUptime Health what `npm run doctor` saw on this server (#12820).

const http = require("http");
const https = require("https");
const {
  PROXY_PROTOCOL_SETTING,
  ingressRequestOf,
  readsProxyProtocol,
} = require("./FollowIngressPort");
const { isPlaceholderValue } = require("./ReplacePlaceholderSecrets");

/*
 * WHY
 *
 * OneUptime Health checks OneUptime from inside: its datastores, its jobs,
 * its settings. What only this server sees - a container that keeps
 * restarting or ran out of memory, the disk filling up, the certificate
 * people get at HOST - `npm run doctor` sees, and only when someone runs
 * it, usually after users complain. Now npm start schedules
 * `npm run doctor -- --report` (DoctorSchedule.js, DOCTOR_SCHEDULE in
 * config.env), and each run tells the server what it found: OneUptime
 * Health lists it under "Seen from the host", master admins are told of
 * what is to fix (once, as of OneUptime's own findings), and OneUptime
 * Health says when the reports stop.
 *
 * WHAT IT SENDS, AND TO WHOM
 *
 * The doctor's --json report (DoctorReport.js, DoctorReport.schema.json),
 * cut to what the server keeps: the doctor's own findings to fix or worth
 * a look - their ids, levels, words and fixes - without their details,
 * which hold log lines, and without where it ran (target). Never a setting,
 * a password or the key. With how often it runs, or null for a run by
 * hand: { everyMinutes, report }. When DOCTOR_SCHEDULE is turned off, npm
 * start says so instead: { stopped: true, tool: "npm-run-doctor" }, and
 * the server no longer awaits the reports.
 *
 * It asks the ingress on this server (ONEUPTIME_HTTP_PORT, as `npm run
 * doctor` does, under the name localhost whatever address it is published
 * on, and at 127.0.0.1:7848 while the ingress takes the PROXY protocol,
 * #12980), never HOST, with the cluster key from config.env
 * (ONEUPTIME_SECRET) in the clusterkey header, URI-encoded, as every request
 * that presents the key does: POST /api/admin/health/host-checks. Only the
 * server's operator holds that key, so nobody else can say what the server
 * saw. Node's http, which never follows a redirect, so the key's header
 * goes nowhere else.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts. Every effect is passed in, so the tests run it
 * without a server.
 */

// Where the server takes it: Common/Types/InstallationHealth/HostChecks' HOST_CHECKS_URL_PATH.
const HOST_CHECKS_PATH = "/api/admin/health/host-checks";

// The report's tool, as the server knows it: HostChecks' HOST_CHECKS_TOOLS.
const HOST_CHECKS_TOOL = "npm-run-doctor";

// Whose view its reports are, as the server's answer names them: HostChecks' HostChecksSource.
const HOST_CHECKS_SOURCE = "host";

const REQUEST_TIMEOUT_MS = 10 * 1000;

/*
 * How often a scheduled doctor may run, as DOCTOR_SCHEDULE and --every say
 * it, in minutes: HostChecks' HOST_CHECKS_EVERY_MINUTES.
 */
const EVERY_MINUTES = { "5m": 5, "10m": 10, "15m": 15, "30m": 30, "1h": 60 };

// Pure: 15m, or 1h, in minutes; null when it is no schedule a doctor may have.
const everyMinutesOf = (value) => {
  const text = String(value === undefined || value === null ? "" : value)
    .trim()
    .toLowerCase();

  return Object.prototype.hasOwnProperty.call(EVERY_MINUTES, text)
    ? EVERY_MINUTES[text]
    : null;
};

/*
 * Pure: what the server is sent of a report (DoctorReport.js's shape),
 * and how often the doctor runs (minutes, or null for a run by hand): the
 * doctor's own findings to fix or worth a look, without their details,
 * its own checks that could not run, and no target but its kind.
 */
const hostChecksBodyOf = (report, everyMinutes) => {
  const given = report || {};
  const target = given.target || {};

  return {
    everyMinutes: typeof everyMinutes === "number" ? everyMinutes : null,
    report: {
      schemaVersion: given.schemaVersion,
      tool: given.tool,
      version: given.version === undefined ? null : given.version,
      checkedAt: given.checkedAt,
      target: {
        kind: target.kind === undefined ? null : target.kind,
        context: null,
        namespace: null,
        release: null,
        folder: null,
        host: null,
      },
      findings: (Array.isArray(given.findings) ? given.findings : [])
        .filter((entry) => {
          return (
            entry &&
            entry.source === "host" &&
            (entry.level === "fix" || entry.level === "warn")
          );
        })
        .map((entry) => {
          return {
            id: entry.id,
            level: entry.level,
            source: entry.source,
            component: entry.component === undefined ? null : entry.component,
            title: entry.title,
            fix: entry.fix === undefined ? null : entry.fix,
            details: [],
          };
        }),
      skipped: (Array.isArray(given.skipped) ? given.skipped : []).filter(
        (entry) => {
          return entry && entry.source === "host";
        },
      ),
      summary: String(given.summary || ""),
      exitCode: given.exitCode,
    },
  };
};

// Pure: what npm start says when DOCTOR_SCHEDULE is turned off.
const stoppedBodyOf = () => {
  return { stopped: true, tool: HOST_CHECKS_TOOL };
};

/*
 * Pure: whether the server has this server's reports, from its answer to the
 * doctor (POST /api/admin/health/doctor): a line of its `hostChecks` is the
 * host's. Only then is there anything to say when DOCTOR_SCHEDULE is turned
 * off.
 */
const awaitsHostReports = (answer) => {
  return Boolean(
    answer &&
      Array.isArray(answer.hostChecks) &&
      answer.hostChecks.some((line) => {
        return Boolean(line) && line.source === HOST_CHECKS_SOURCE;
      }),
  );
};

/*
 * Pure: what the server's answer means: { told, message, fix }, the message
 * and fix when it was not told.
 */
const describeAnswer = (answer, ingressUrl) => {
  if (answer && answer.status === 200) {
    return { told: true, message: null, fix: null };
  }

  if (!answer || answer.error) {
    return {
      told: false,
      message: `OneUptime did not answer at ${ingressUrl} (${(answer && answer.error) || "no answer"}), so OneUptime Health was not told what this run found.`,
      fix: "Start it with npm start: the next run tells it.",
    };
  }

  if (answer.status === 404) {
    return {
      told: false,
      message:
        "This OneUptime does not take the doctor's reports yet, so OneUptime Health does not show what this server sees.",
      fix: "Update it with npm run update: the next run tells it.",
    };
  }

  if (answer.status >= 400 && answer.status < 500) {
    return {
      told: false,
      message: `OneUptime did not take the report (HTTP ${answer.status}), so OneUptime Health was not told what this run found.`,
      fix: "Check that ONEUPTIME_SECRET in config.env is the key OneUptime runs with: run npm start.",
    };
  }

  return {
    told: false,
    message: `OneUptime could not keep the report (HTTP ${answer.status}), so OneUptime Health was not told what this run found.`,
    fix: "Run npm run doctor to see why.",
  };
};

/*
 * Sends options.body as JSON, with options.method: { status, json } or
 * { error } (an error code). It never follows a redirect and waits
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
      const body = JSON.stringify(options.body);
      const headers = Object.assign(
        {
          "Content-Type": "application/json",
          "Content-Length": Buffer.byteLength(body),
        },
        options.headers || {},
      );

      request = client.request(
        url,
        {
          method: options.method || "POST",
          headers: headers,
          timeout: REQUEST_TIMEOUT_MS,
        },
        (response) => {
          let text = "";
          response.setEncoding("utf8");
          response.on("data", (chunk) => {
            if (text.length < 64 * 1024) {
              text += chunk;
            }
          });
          response.on("end", () => {
            let json = null;

            try {
              json = JSON.parse(text);
            } catch (_error) {
              json = null;
            }

            finish({ status: response.statusCode, json: json });
          });
        },
      );

      request.on("timeout", () => {
        request.destroy();
        finish({ error: "ETIMEDOUT" });
      });
      request.on("error", (error) => {
        finish({ error: (error && error.code) || "ERROR" });
      });
      request.end(body);
    } catch (error) {
      finish({ error: (error && error.code) || "EINVAL" });
    }
  });
};

/*
 * Tells the server: given { settings (config.env's, a Map), body
 * (hostChecksBodyOf's or stoppedBodyOf's), request }. Resolves
 * describeAnswer's { told, message, fix }; a config.env with no key of its
 * own tells nothing.
 */
const sendHostChecks = async (given) => {
  const settings = given.settings || new Map();
  const request = given.request || defaultRequest;
  const body = given.body;
  const secret = String(settings.get("ONEUPTIME_SECRET") || "").trim();
  /*
   * While the ingress takes the PROXY protocol (#12980), at 127.0.0.1:7848,
   * where it takes this server's own requests without it, as the doctor
   * asks.
   */
  const proxyProtocol = readsProxyProtocol(
    settings.get(PROXY_PROTOCOL_SETTING),
  );
  const ingress = ingressRequestOf(
    settings.get("ONEUPTIME_HTTP_PORT"),
    proxyProtocol,
  );
  const ingressUrl = ingress ? ingress.url : "http://localhost";
  const ingressHost = ingress ? ingress.host : "localhost";

  if (secret && !isPlaceholderValue(secret)) {
    /*
     * A POST, as every request that presents the cluster key, and the key
     * URI-encoded, as the app presents its own and compares what it is
     * sent (ClusterKeyAuthorization.getClusterKey). The body holds only
     * what the doctor found.
     */
    const answer = await request(`${ingressUrl}${HOST_CHECKS_PATH}`, {
      method: "POST",
      headers: { Host: ingressHost, clusterkey: encodeURIComponent(secret) },
      body: body,
    });

    return describeAnswer(answer, ingressUrl);
  }

  return {
    told: false,
    message:
      "config.env has no ONEUPTIME_SECRET of its own, so OneUptime Health was not told what this run found.",
    fix: "Run npm start: it sets one.",
  };
};

module.exports = {
  EVERY_MINUTES,
  HOST_CHECKS_PATH,
  HOST_CHECKS_SOURCE,
  HOST_CHECKS_TOOL,
  awaitsHostReports,
  describeAnswer,
  everyMinutesOf,
  hostChecksBodyOf,
  sendHostChecks,
  stoppedBodyOf,
};
