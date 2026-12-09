// Tells this OneUptime how a run of `npm run backup` went (backup.sh calls it).

const fs = require("fs");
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
 * On the Community Edition a server's backups are `npm run backup`: a
 * pg_dump into the Backups folder. The server knew nothing of it, so the
 * Admin Dashboard's Server Setup could only take the admin's word that the
 * server is backed up (#7026). Now backup.sh, once pg_dump is done, runs
 * this with how it went, and the server keeps it: Server Setup then says
 * "Backed up with npm run backup", that the last backup failed, or that it
 * is more than a week old.
 *
 * WHAT IT SENDS, AND TO WHOM
 *
 * Whether pg_dump finished and wrote a dump that is not empty, the dump's
 * size, how the ClickHouse part went - ok, failed, or skipped when it was
 * not asked for (#12910) - why a run that made no dump was refused:
 * no-room, the backup folder had no room for it (#12897) - and how its copy
 * off the server went: ok, failed, or skipped when BACKUP_OFFSITE_DESTINATION
 * is empty or there was no dump to copy (#12899), or clickhouse-not-copied
 * when the dump was copied and ClickHouse's native backup stays where
 * ClickHouse wrote it, such as File(...) in its own volume (#13028) - and
 * how its restore
 * check went, when one ran (#12907): ok, failed when the dump did not
 * restore, unchecked when the check could not run, with how long the restore
 * took, and whether checks run weekly (BACKUP_VERIFY=weekly):
 * { succeeded, sizeInBytes, clickhouse, refused, offsite, verified,
 * verifySeconds, verifyWeekly }. `succeeded`
 * stays PostgreSQL's alone, so a copy that failed is no failed backup, and
 * an older server, which reads `succeeded` and `sizeInBytes` and nothing
 * else, takes it as it did. Never a path, a host, a destination or a
 * password. The server keeps the time it was told.
 *
 * It asks the ingress on this server (ONEUPTIME_HTTP_PORT, as `npm run
 * doctor` does, under the name localhost whatever address it is published
 * on, or 127.0.0.1:7848 while INGRESS_PROXY_PROTOCOL=true, #12980), never
 * HOST, with the cluster key from config.env
 * (ONEUPTIME_SECRET) in the clusterkey header, URI-encoded, as every request
 * that presents the key does: POST /api/admin/health/backup-run. Only the
 * server's operator holds that key, so nobody else can mark the server as
 * backed up. Node's http, which never follows a redirect, so the key's
 * header goes nowhere else.
 *
 * NEVER CHANGES HOW THE BACKUP WENT
 *
 * The backup is done before this runs, and backup.sh's exit status is the
 * backup's. A server that cannot be told - stopped, an older release that
 * answers 404, a key it does not take - is said in one line, and the backup
 * stays in its folder.
 *
 *   node Scripts/Install/BackupScriptRun.js <pg_dump's exit status> <the dump> [--clickhouse=ok|failed|skipped] [--refused=no-room] [--offsite=ok|failed|skipped|clickhouse-not-copied] [--verified=ok|failed|unchecked] [--verify-seconds=<seconds>] [--verify-weekly=true]
 *
 * Anything after the dump is an option, --name=value, so what a later run
 * reports (the offsite copy, #12899) is one more option rather than one more
 * position. An option it does not know is ignored.
 *
 * backup.sh runs it through Scripts/Install/WithConfig.sh, so config.env's
 * settings are in its environment. CommonJS with no dependencies and no
 * syntax newer than Node.js 12, as the other install scripts. Every effect
 * is passed in to run(), so the tests run it without a server.
 */

// Where the server takes it: Common/Types/Backup/BackupScriptRun's BACKUP_SCRIPT_RUN_URL_PATH.
const BACKUP_SCRIPT_RUN_PATH = "/api/admin/health/backup-run";

const REQUEST_TIMEOUT_MS = 10 * 1000;

// How the ClickHouse part of a run went: Common/Types/Backup/BackupScriptRun's BackupScriptClickhouseOutcome.
const CLICKHOUSE_OUTCOMES = ["ok", "failed", "skipped"];

// Why a run made no dump: Common/Types/Backup/BackupScriptRun's BackupScriptRefusal.
const REFUSALS = ["no-room"];

// How the copy off the server went: Common/Types/Backup/BackupScriptRun's BackupScriptOffsiteOutcome.
const OFFSITE_OUTCOMES = ["ok", "failed", "skipped", "clickhouse-not-copied"];

// How the restore check went: Common/Types/Backup/BackupRestoreChecks' BackupRestoreCheckOutcome.
const VERIFY_OUTCOMES = ["ok", "failed", "unchecked"];

/*
 * Pure: the --name=value options after the dump, as { name: value }. An
 * argument that is not one is ignored.
 */
const optionsOf = (args) => {
  const options = {};

  for (const arg of args || []) {
    const match = /^--([a-z][a-z-]*)=(.*)$/.exec(String(arg));

    if (match) {
      options[match[1]] = match[2];
    }
  }

  return options;
};

/*
 * Pure: how the run went, from pg_dump's exit status, the dump's size (null
 * when there is no dump to measure), how the ClickHouse part went, why the
 * run was refused, how its copy off the server went, and how its restore
 * check went ({ verified, verifySeconds, verifyWeekly }, as the options say
 * them). A ClickHouse outcome that is not ok, failed or skipped, or an
 * offsite one that is none of OFFSITE_OUTCOMES, is left out, as a backup.sh
 * from before it said one leaves it out, and so
 * is a refusal that is not one, or of a run that made its dump. So is a
 * restore check that is not ok, failed or unchecked, or of a run that made
 * no dump, and a time that is not whole seconds.
 */
const backupOutcomeOf = (
  exitStatus,
  sizeInBytes,
  clickhouse,
  refused,
  offsite,
  verify,
) => {
  const succeeded =
    String(exitStatus).trim() === "0" &&
    typeof sizeInBytes === "number" &&
    sizeInBytes > 0;
  const outcome = {
    succeeded: succeeded,
    sizeInBytes: succeeded ? sizeInBytes : null,
  };

  if (CLICKHOUSE_OUTCOMES.indexOf(clickhouse) !== -1) {
    outcome.clickhouse = clickhouse;
  }

  if (!succeeded && REFUSALS.indexOf(refused) !== -1) {
    outcome.refused = refused;
  }

  if (OFFSITE_OUTCOMES.indexOf(offsite) !== -1) {
    outcome.offsite = offsite;
  }

  const check = verify || {};

  if (succeeded && VERIFY_OUTCOMES.indexOf(check.verified) !== -1) {
    outcome.verified = check.verified;

    if (
      check.verified !== "unchecked" &&
      /^[0-9]{1,9}$/.test(String(check.verifySeconds))
    ) {
      outcome.verifySeconds = parseInt(check.verifySeconds, 10);
    }
  }

  if (String(check.verifyWeekly) === "true") {
    outcome.verifyWeekly = true;
  }

  return outcome;
};

// The size of the dump, or null when it is not there.
const defaultSizeOf = (file) => {
  try {
    return fs.statSync(file).size;
  } catch (_error) {
    return null;
  }
};

/*
 * Pure: the one line to print for the server's answer, and whether the
 * server was told.
 */
const describeAnswer = (answer, outcome, ingressUrl) => {
  if (!answer || answer.error) {
    return {
      told: false,
      line: `OneUptime did not answer at ${ingressUrl} (${(answer && answer.error) || "no answer"}), so it was not told about this backup. Start it with npm start, and the next backup tells it.`,
    };
  }

  if (answer.status === 200) {
    let line =
      "OneUptime was told about this backup: Server Setup in the Admin Dashboard shows when the last one finished.";

    if (outcome.refused === "no-room") {
      line =
        "OneUptime was told that this backup failed for lack of disk space: Server Setup in the Admin Dashboard says so until a backup succeeds.";
    } else if (!outcome.succeeded) {
      line =
        "OneUptime was told that this backup failed: Server Setup in the Admin Dashboard says so until a backup succeeds.";
    } else if (outcome.clickhouse === "failed") {
      line =
        "OneUptime was told that the ClickHouse part of this backup failed: Server Setup in the Admin Dashboard says so until a backup succeeds.";
    } else if (outcome.verified === "failed") {
      line =
        "OneUptime was told that this backup does not restore: Server Setup in the Admin Dashboard says so until a restore check passes.";
    } else if (outcome.offsite === "failed") {
      line =
        "OneUptime was told that this backup succeeded, and that copying it off the server failed: Server Setup in the Admin Dashboard says so until a backup is copied.";
    } else if (outcome.verified === "unchecked") {
      line =
        "OneUptime was told about this backup, and that its restore check could not run: Server Setup in the Admin Dashboard says so until a check passes.";
    } else if (outcome.verified === "ok") {
      line =
        "OneUptime was told about this backup, and that it restores: Server Setup in the Admin Dashboard shows when it was checked.";
    } else if (outcome.offsite === "clickhouse-not-copied") {
      line =
        "OneUptime was told about this backup, and that its ClickHouse part stays where ClickHouse wrote it: Server Setup in the Admin Dashboard says so.";
    }

    return { told: true, line: line };
  }

  if (answer.status === 404) {
    return {
      told: false,
      line: "This OneUptime does not record backups yet, so Server Setup still asks whether the server is backed up. Update it with npm run update, and the next backup tells it.",
    };
  }

  if (answer.status >= 400 && answer.status < 500) {
    return {
      told: false,
      line: `OneUptime did not accept ONEUPTIME_SECRET from config.env (HTTP ${answer.status}), so it was not told about this backup. Run npm run doctor to see why.`,
    };
  }

  return {
    told: false,
    line: `OneUptime could not record this backup (HTTP ${answer.status}). Run npm run doctor to see why.`,
  };
};

/*
 * Sends options.body as JSON, with options.method: { status, json } or
 * { error } (an error code). It never follows a redirect and waits
 * options.timeout milliseconds at most, REQUEST_TIMEOUT_MS when it gives
 * none. FinishSetup.js asks the app with it too.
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
          timeout: options.timeout || REQUEST_TIMEOUT_MS,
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
 * Tells the server, and prints what happened: 0 when it was told, 1 when it
 * was not. backup.sh ignores which.
 */
const run = async (given) => {
  const argv = given.argv || [];
  const env = given.env || {};
  const print = given.print || console.log;
  const request = given.request || defaultRequest;
  const sizeOf = given.sizeOf || defaultSizeOf;

  const file = argv[1] ? String(argv[1]) : "";
  const options = optionsOf(argv.slice(2));
  const outcome = backupOutcomeOf(
    argv[0],
    file ? sizeOf(file) : null,
    options.clickhouse,
    options.refused,
    options.offsite,
    {
      verified: options.verified,
      verifySeconds: options["verify-seconds"],
      verifyWeekly: options["verify-weekly"],
    },
  );
  const secret = String(env.ONEUPTIME_SECRET || "").trim();
  const ingress = ingressRequestOf(
    env.ONEUPTIME_HTTP_PORT,
    readsProxyProtocol(env[PROXY_PROTOCOL_SETTING]),
  );
  const ingressUrl = ingress ? ingress.url : "http://localhost";
  const ingressHost = ingress ? ingress.host : "localhost";

  if (secret && !isPlaceholderValue(secret)) {
    /*
     * A POST, as every request that presents the cluster key, and the key
     * URI-encoded, as the app presents its own and compares what it is
     * sent (ClusterKeyAuthorization.getClusterKey). The body says only how
     * the run went.
     */
    const answer = await request(`${ingressUrl}${BACKUP_SCRIPT_RUN_PATH}`, {
      method: "POST",
      headers: { Host: ingressHost, clusterkey: encodeURIComponent(secret) },
      body: outcome,
    });

    const said = describeAnswer(answer, outcome, ingressUrl);

    print(said.line);

    return said.told ? 0 : 1;
  }

  print(
    "config.env has no ONEUPTIME_SECRET of its own, so OneUptime was not told about this backup. npm start sets one.",
  );

  return 1;
};

module.exports = {
  BACKUP_SCRIPT_RUN_PATH,
  CLICKHOUSE_OUTCOMES,
  OFFSITE_OUTCOMES,
  REFUSALS,
  VERIFY_OUTCOMES,
  backupOutcomeOf,
  defaultRequest,
  describeAnswer,
  optionsOf,
  run,
};

if (require.main === module) {
  run({ argv: process.argv.slice(2), env: process.env })
    .then((code) => {
      process.exit(code);
    })
    .catch((error) => {
      console.log(
        `OneUptime was not told about this backup: ${(error && error.message) || error}`,
      );
      process.exit(1);
    });
}
