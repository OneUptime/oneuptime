// Says what is wrong with a OneUptime started from compose.quickstart.yml, and the fix for each (#12818).

/*
 * WHY
 *
 * compose.quickstart.yml runs OneUptime with neither the repository nor
 * Node.js on the host, so `npm run doctor` - which lives in the repository
 * and runs on the host's Node.js - is not there, and its users had only
 * `docker compose ps` and `logs`. This is their doctor. The quickstart runs
 * it on the app's image, which has Node.js, in a container of its own on
 * the quickstart's network (its doctor service, under the doctor profile,
 * which `up` never starts):
 *
 *   docker compose -f compose.quickstart.yml run --rm doctor
 *
 * It checks each datastore by its name there - PostgreSQL at postgres:5432,
 * Valkey at valkey:6379, ClickHouse's /ping at clickhouse:8123, or where
 * .env points them - asks the app whether it is ready (/status/ready), and
 * asks OneUptime what it sees of itself (POST /api/admin/health/doctor, as
 * npm run doctor and diagnose.sh do), with the cluster key init-secrets
 * wrote to the server-secrets volume, which it gets read-only. It prints
 * each finding with its fix, worst first, as npm run doctor does, and
 * --json and --quiet print what npm run doctor -- --json and --quiet print
 * (DoctorReport.js, #12821).
 *
 * Without the Docker socket it cannot read the containers' states, so it
 * says which command shows them. It gets the socket only when the operator
 * hands it over, read-only, for that run:
 *
 *   docker compose -f compose.quickstart.yml run --rm -u root \
 *     -v /var/run/docker.sock:/var/run/docker.sock:ro doctor
 *
 * The app's image holds it in /usr/src/Scripts/Install, beside the modules
 * it shares with npm run doctor (packages/App/Dockerfile.tpl copies them),
 * so it needs nothing the image does not have. CommonJS with no other
 * dependencies, as the other install scripts.
 *
 * Exit codes, as npm run doctor's: 0 when nothing needs fixing, 1 when
 * something does, 2 when an option is not one it knows. --exit-zero exits
 * 0 whatever it finds.
 */

const fs = require("fs");
const http = require("http");
const net = require("net");
const os = require("os");
const path = require("path");
const { finding } = require("./DoctorFinding");
const { doctorReportOf, quietLinesOf } = require("./DoctorReport");
const { uncheckedNotesOf, uncheckedSummaryOf } = require("./UncheckedChecks");

// The quickstart's own commands, run beside compose.quickstart.yml.
const COMPOSE = "docker compose -f compose.quickstart.yml";
const DOCTOR_COMMAND = `${COMPOSE} run --rm doctor`;
const WITH_SOCKET_COMMAND = `${COMPOSE} run --rm -u root -v /var/run/docker.sock:/var/run/docker.sock:ro doctor`;

// Where init-secrets writes the installation's keys: the server-secrets volume.
const SECRETS_FOLDER =
  process.env.DOCTOR_SECRETS_FOLDER || "/run/oneuptime-secrets";

// The Docker socket, when the operator hands it over.
const DOCKER_SOCKET =
  process.env.DOCTOR_DOCKER_SOCKET || "/var/run/docker.sock";

// How long a datastore, the app or Docker gets to answer.
const CHECK_TIMEOUT_MS = 5000;

// The app answers its doctor within about 10 seconds, each read under a deadline (#12760).
const SERVER_TIMEOUT_MS = 20000;

const GUIDES_ORIGIN = "https://oneuptime.com";
const DOCS_URL = `${GUIDES_ORIGIN}/docs/installation/docker-compose`;

// The marks npm run doctor prints (StartOutput.js), and its note's.
const MARKS = { fix: "✗", warn: "!", note: "•", ok: "✓" };

// Worst first, as npm run doctor lists them.
const LEVEL_ORDER = ["fix", "warn", "note", "ok"];

const OPTIONS = ["--json", "--quiet", "--exit-zero", "--help", "-h"];

// The app, at its name on the quickstart's network.
const appHost = process.env.SERVER_APP_HOSTNAME || "app";
const appPort = process.env.APP_PORT || "3002";
const doctorUrl =
  "http://" + appHost + ":" + appPort + "/api/admin/health/doctor";
const readyUrl = "http://" + appHost + ":" + appPort + "/status/ready";

/*
 * EnvironmentConfig.isShippedSecretValue, word for word (ClusterKeyGuard
 * runs both over the same values): OneUptime refuses such a key from every
 * caller, so presenting it would earn only a 401 that says nothing of why.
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
 * A key init-secrets wrote to the server-secrets volume, as the app reads
 * it there ("$(cat <file>)", which drops the newlines it ends with and
 * nothing else): "" when it is not there.
 */
const secretOf = (name) => {
  try {
    return fs
      .readFileSync(path.join(SECRETS_FOLDER, name), "utf8")
      .replace(/\n+$/, "");
  } catch (_error) {
    return "";
  }
};

// The datastores, where the app reaches them: by name on the quickstart's network, or where .env points.
const datastoresOf = (env) => {
  return {
    postgres: {
      host: env.DATABASE_HOST || "postgres",
      port: Number(env.DATABASE_PORT) || 5432,
    },
    valkey: {
      host: env.VALKEY_HOST || "valkey",
      port: Number(env.VALKEY_PORT) || 6379,
    },
    clickhouse: {
      host: env.CLICKHOUSE_HOST || "clickhouse",
      port: Number(env.CLICKHOUSE_PORT) || 8123,
    },
  };
};

// Why nothing answered, in words.
const reasonOf = (error, host, port) => {
  const code = error && error.code ? error.code : "";

  if (code === "ENOTFOUND" || code === "EAI_AGAIN") {
    return `the name ${host} does not resolve here: a stopped container has no address on the network`;
  }

  if (code === "ECONNREFUSED") {
    return `nothing listens on port ${port}`;
  }

  if (code === "ETIMEDOUT") {
    return `no answer within ${CHECK_TIMEOUT_MS / 1000} seconds`;
  }

  return error && error.message ? error.message : String(error);
};

// The start of what a server said, on one line.
const shortOf = (text) => {
  const line = String(text || "")
    .replace(/\s+/g, " ")
    .trim();

  return line.length > 120 ? `${line.slice(0, 117)}...` : line;
};

/*
 * Whether something takes a connection at host:port - and, given `hello`,
 * answers it: { answer } or { error }.
 */
const connect = (host, port, hello) => {
  return new Promise((resolve) => {
    const socket = net.connect({ host: host, port: port });
    let timer = null;
    let isDone = false;
    const end = (result) => {
      if (!isDone) {
        isDone = true;
        clearTimeout(timer);
        socket.destroy();
        resolve(result);
      }
    };

    timer = setTimeout(() => {
      end({ error: { code: "ETIMEDOUT" } });
    }, CHECK_TIMEOUT_MS);

    socket.on("connect", () => {
      if (hello) {
        socket.write(hello);
      } else {
        end({ answer: "" });
      }
    });
    socket.on("data", (data) => {
      end({ answer: String(data) });
    });
    socket.on("error", (error) => {
      end({ error: error });
    });
    socket.on("close", () => {
      end({ error: { message: "it closed the connection without an answer" } });
    });
  });
};

// A GET: { status, body }, or { error } when nothing answers.
const get = (options) => {
  return new Promise((resolve) => {
    const asked = http.get(options, (response) => {
      let body = "";

      response.setEncoding("utf8");
      response.on("data", (chunk) => {
        if (body.length < 4 * 1024 * 1024) {
          body += chunk;
        }
      });
      response.on("end", () => {
        resolve({ status: response.statusCode, body: body });
      });
    });

    asked.setTimeout(CHECK_TIMEOUT_MS, () => {
      asked.destroy(
        Object.assign(new Error("timed out"), { code: "ETIMEDOUT" }),
      );
    });
    asked.on("error", (error) => {
      resolve({ error: error });
    });
  });
};

// A promise, or { error: ETIMEDOUT } once `ms` have passed without it.
const withDeadline = (promise, ms) => {
  let timer = null;

  return Promise.race([
    promise,
    new Promise((resolve) => {
      timer = setTimeout(() => {
        resolve({ error: { code: "ETIMEDOUT" } });
      }, ms);
    }),
  ]).then(
    (result) => {
      clearTimeout(timer);
      return result;
    },
    (error) => {
      clearTimeout(timer);
      throw error;
    },
  );
};

/*
 * Pure: what the datastores' answers say. `stores` as datastoresOf makes
 * them, `answers` { postgres, valkey, clickhouse } as connect and get give
 * them.
 */
const datastoreFindingsOf = (stores, answers) => {
  const findings = [];
  const startFix = (name, store, setting) => {
    return store.host === name
      ? `Start it with ${COMPOSE} up -d. If it stops again, read why: ${COMPOSE} logs ${name} --tail=100`
      : `Check that it runs at ${store.host}:${store.port}, as ${setting} in .env says, and that this server reaches it.`;
  };
  const where = (store) => {
    return `${store.host}:${store.port}`;
  };

  if (answers.postgres.error) {
    findings.push(
      finding(
        { id: "postgres", component: "postgres" },
        "fix",
        `PostgreSQL does not answer at ${where(stores.postgres)} (${reasonOf(answers.postgres.error, stores.postgres.host, stores.postgres.port)}), so OneUptime can neither read nor save anything.`,
        startFix("postgres", stores.postgres, "DATABASE_HOST"),
      ),
    );
  } else {
    findings.push(
      finding(
        { id: "postgres-ok", component: "postgres" },
        "ok",
        `PostgreSQL answers at ${where(stores.postgres)}.`,
      ),
    );
  }

  if (answers.valkey.error) {
    findings.push(
      finding(
        { id: "valkey", component: "valkey" },
        "fix",
        `Valkey does not answer at ${where(stores.valkey)} (${reasonOf(answers.valkey.error, stores.valkey.host, stores.valkey.port)}), so background jobs and live updates stop.`,
        startFix("valkey", stores.valkey, "VALKEY_HOST"),
      ),
    );
  } else {
    findings.push(
      finding(
        { id: "valkey-ok", component: "valkey" },
        "ok",
        `Valkey answers at ${where(stores.valkey)}.`,
      ),
    );
  }

  if (answers.clickhouse.error) {
    findings.push(
      finding(
        { id: "clickhouse", component: "clickhouse" },
        "fix",
        `ClickHouse does not answer at ${where(stores.clickhouse)} (${reasonOf(answers.clickhouse.error, stores.clickhouse.host, stores.clickhouse.port)}), so logs, traces and metrics are neither saved nor shown.`,
        startFix("clickhouse", stores.clickhouse, "CLICKHOUSE_HOST"),
      ),
    );
  } else if (answers.clickhouse.status !== 200) {
    findings.push(
      finding(
        { id: "clickhouse", component: "clickhouse" },
        "fix",
        `ClickHouse answers its /ping at ${where(stores.clickhouse)} with HTTP ${answers.clickhouse.status}, not 200.`,
        `Read its log: ${COMPOSE} logs clickhouse --tail=100`,
      ),
    );
  } else {
    findings.push(
      finding(
        { id: "clickhouse-ok", component: "clickhouse" },
        "ok",
        `ClickHouse answers at ${where(stores.clickhouse)}.`,
      ),
    );
  }

  return findings;
};

// Pure: what the app's /status/ready answered.
const appFindingsOf = (ready) => {
  const at = `${appHost}:${appPort}`;

  if (ready.error) {
    return [
      finding(
        { id: "app-not-answering", component: "app" },
        "fix",
        `The app does not answer at ${at} (${reasonOf(ready.error, appHost, appPort)}), so nobody can use OneUptime.`,
        `Start it with ${COMPOSE} up -d, and read its log: ${COMPOSE} logs app --tail=200`,
      ),
    ];
  }

  if (ready.status !== 200) {
    return [
      finding(
        { id: "app-not-ready", component: "app" },
        "fix",
        `The app answers at ${at}, but is not ready (HTTP ${ready.status}${ready.body ? `: ${shortOf(ready.body)}` : ""}).`,
        `While OneUptime starts, this takes a few minutes; then run ${DOCTOR_COMMAND} again. If it stays so, read the app's log: ${COMPOSE} logs app --tail=200`,
      ),
    ];
  }

  return [
    finding(
      { id: "app-ready", component: "app" },
      "ok",
      `The app is ready at ${at}.`,
    ),
  ];
};

// The fix of a finding OneUptime answered: its fix, and where to make it (as npm run doctor says it).
const serverFixOf = (entry, publicUrl) => {
  const where = entry.adminPath
    ? `${publicUrl || ""}${entry.adminPath}`
    : entry.guidePath
      ? `${GUIDES_ORIGIN}${entry.guidePath}`
      : null;

  if (String(entry.id || "").indexOf("setup-") === 0 && where) {
    return entry.adminPath ? `Set it up at ${where}` : `See ${where}`;
  }

  if (entry.fixSentence && where) {
    return `${entry.fixSentence} ${where}`;
  }

  return entry.fixSentence || where;
};

/*
 * Pure: what OneUptime said of itself, as npm run doctor says it: each of
 * its findings with OneUptime's own id, the checks that could not run, or
 * why it did not say. `response`: { status, json }, { error }, or
 * { keyMissing } when there was no key to ask with.
 */
const serverFindingsOf = (response, publicUrl) => {
  const logs = `${COMPOSE} logs app --tail=200`;

  if (!response || response.keyMissing) {
    return [
      finding(
        "server-key-unreadable",
        "warn",
        "The cluster key is not in the server-secrets volume, or is a value OneUptime ships, so the doctor did not ask OneUptime how it is.",
        `Start OneUptime with ${COMPOSE} up -d: init-secrets writes the key on the first start. If .env sets ONEUPTIME_SECRET, give it a long random value, such as the output of openssl rand -hex 32.`,
      ),
    ];
  }

  if (response.error) {
    return [
      finding(
        "server-not-answering",
        "fix",
        response.error.code === "ETIMEDOUT"
          ? `OneUptime did not answer its own health check within ${SERVER_TIMEOUT_MS / 1000} seconds, so the doctor could not tell how its databases, migrations, queues and setup are. A datastore may be hanging.`
          : `OneUptime did not answer its own health check (${reasonOf(response.error, appHost, appPort)}), so the doctor could not tell how its databases, migrations, queues and setup are.`,
        `Read the app's log: ${logs}, then run ${DOCTOR_COMMAND} again.`,
      ),
    ];
  }

  if (response.status === 404) {
    return [
      finding(
        "server-too-old",
        "warn",
        "This version of OneUptime cannot tell the doctor how its databases, migrations, queues and setup are.",
        `Update OneUptime with ${COMPOSE} pull, then ${COMPOSE} up -d.`,
      ),
    ];
  }

  if (response.status === 400 || response.status === 401) {
    return [
      finding(
        "server-key-refused",
        "warn",
        "OneUptime did not accept the cluster key in the server-secrets volume, so it runs with another one and the doctor cannot ask it how it is.",
        `Run ${COMPOSE} up -d, so OneUptime runs with the key in the volume, or with ONEUPTIME_SECRET from .env.`,
      ),
    ];
  }

  if (response.status !== 200 || !response.json) {
    return [
      finding(
        "server-answer-unreadable",
        "warn",
        `OneUptime could not say how its databases, migrations, queues and setup are (HTTP ${response.status}).`,
        `Read the app's log: ${logs}`,
      ),
    ];
  }

  const answer = response.json;
  const findings = [];

  for (const entry of Array.isArray(answer.findings) ? answer.findings : []) {
    if (
      !entry ||
      !entry.sentence ||
      (entry.level !== "fix" && entry.level !== "warn")
    ) {
      continue;
    }

    findings.push(
      Object.assign(
        finding(
          { id: entry.id, component: entry.title },
          entry.level,
          `${entry.title ? `${entry.title}: ` : ""}${entry.sentence}`,
          serverFixOf(entry, publicUrl),
        ),
        { source: "server", sentence: entry.sentence },
      ),
    );
  }

  // A check that could not run is never read as a pass (#12759).
  for (const note of uncheckedNotesOf(answer)) {
    findings.push(
      Object.assign(finding("server-checks-not-run", "note", note.message), {
        uncheckedCount: note.count,
        serverCheckedCount: note.checkedCount,
      }),
    );
  }

  if (findings.length === 0) {
    // The queues are moving only when the server read it (#12927), as npm run doctor says.
    const isQueueWorkersChecked =
      Array.isArray(answer.checked) &&
      answer.checked.indexOf("queue-workers") !== -1;

    findings.push(
      finding(
        "server-healthy",
        "ok",
        isQueueWorkersChecked
          ? "PostgreSQL, ClickHouse and Valkey answer, migrations are complete, the queues are moving and the server is set up."
          : "PostgreSQL, ClickHouse and Valkey answer, migrations are complete and the server is set up.",
      ),
    );

    if (!isQueueWorkersChecked) {
      findings.push(
        finding(
          "queue-workers-unchecked",
          "note",
          "Whether a server takes jobs from the background queues could not be read: Valkey may not list its connections (CLIENT LIST), or OneUptime is older than this check.",
        ),
      );
    }
  }

  const version = answer.version || {};

  if (version.current && !version.isUpdateAvailable) {
    findings.push(
      finding(
        "version-current",
        "ok",
        version.latest
          ? `OneUptime ${version.current}, the latest release.`
          : `OneUptime ${version.current}.`,
      ),
    );
  }

  return findings;
};

// Pure: the containers' states, as Docker lists them for this quickstart's project.
const containerFindingsOf = (containers) => {
  const logs = (service) => {
    return `${COMPOSE} logs ${service} --tail=100`;
  };
  const services = (Array.isArray(containers) ? containers : []).filter(
    (container) => {
      const labels = (container && container.Labels) || {};

      // The doctor's own run, and every other one-off container.
      return (
        labels["com.docker.compose.service"] &&
        labels["com.docker.compose.oneoff"] !== "True"
      );
    },
  );
  const findings = [];

  if (services.length === 0) {
    return [
      finding(
        "service-no-container",
        "fix",
        "This quickstart has no containers: OneUptime was never started here, or was removed.",
        `Start it with ${COMPOSE} up -d.`,
      ),
    ];
  }

  for (const container of services) {
    const service = container.Labels["com.docker.compose.service"];
    const state = String(container.State || "");
    const status = String(container.Status || state);

    if (service === "init-secrets") {
      if (state !== "exited" || /^Exited \(0\)/.test(status)) {
        continue;
      }

      findings.push(
        finding(
          { id: "init-secrets-failed", component: service },
          "fix",
          `init-secrets did not finish (${status}), so OneUptime has no keys to start with.`,
          `Read why: ${COMPOSE} logs init-secrets`,
        ),
      );
      continue;
    }

    if (state === "restarting") {
      findings.push(
        finding(
          { id: "service-restarting", component: service },
          "fix",
          `${service} keeps restarting (${status}).`,
          `Read why: ${logs(service)}`,
        ),
      );
    } else if (state !== "running") {
      findings.push(
        finding(
          { id: "service-stopped", component: service },
          "fix",
          `${service} is not running (${status}).`,
          `Start it with ${COMPOSE} up -d, and read why it stopped: ${logs(service)}`,
        ),
      );
    } else if (status.indexOf("(unhealthy)") !== -1) {
      findings.push(
        finding(
          { id: "service-unhealthy", component: service },
          "fix",
          `${service} runs, but its health check fails (${status}).`,
          `Read why: ${logs(service)}`,
        ),
      );
    } else if (status.indexOf("(health: starting)") !== -1) {
      findings.push(
        finding(
          { id: "service-starting", component: service },
          "warn",
          `${service} is still starting (${status}).`,
          `Wait a few minutes, then run ${DOCTOR_COMMAND} again.`,
        ),
      );
    }
  }

  if (findings.length === 0) {
    findings.push(
      finding(
        "services-running",
        "ok",
        `Every container runs: ${services
          .map((container) => {
            return container.Labels["com.docker.compose.service"];
          })
          .filter((service) => {
            return service !== "init-secrets";
          })
          .sort()
          .join(", ")}.`,
      ),
    );
  }

  return findings;
};

// The note when the containers' states could not be read, and why.
const containersUncheckedOf = (why) => {
  return [
    finding(
      "containers-unchecked",
      "note",
      `The containers' states were not read: ${why}.`,
      `Run ${COMPOSE} ps to see them, or give the doctor the Docker socket, read-only: ${WITH_SOCKET_COMMAND}`,
    ),
  ];
};

// The containers of this quickstart's project, from the Docker socket the operator handed over.
const checkContainers = async () => {
  let isSocket = false;

  try {
    isSocket = fs.statSync(DOCKER_SOCKET).isSocket();
  } catch (_error) {
    isSocket = false;
  }

  if (!isSocket) {
    return containersUncheckedOf("this doctor has no Docker socket");
  }

  const own = await get({
    socketPath: DOCKER_SOCKET,
    path: `/containers/${os.hostname()}/json`,
  });

  if (own.error || own.status !== 200) {
    return containersUncheckedOf(
      own.error && own.error.code === "EACCES"
        ? "this doctor may not use the Docker socket (run it with -u root)"
        : `Docker did not say which project this doctor runs in (${own.error ? reasonOf(own.error, "docker", 0) : `HTTP ${own.status}`})`,
    );
  }

  let labels = {};

  try {
    labels = (JSON.parse(own.body).Config || {}).Labels || {};
  } catch (_error) {
    labels = {};
  }

  const project = labels["com.docker.compose.project"];

  if (!project) {
    return containersUncheckedOf(
      "this doctor does not run under Docker Compose",
    );
  }

  const listed = await get({
    socketPath: DOCKER_SOCKET,
    path: `/containers/json?${new URLSearchParams({
      all: "1",
      filters: JSON.stringify({
        label: [`com.docker.compose.project=${project}`],
      }),
    }).toString()}`,
  });

  try {
    if (listed.error || listed.status !== 200) {
      throw new Error(
        listed.error ? reasonOf(listed.error, "docker", 0) : listed.status,
      );
    }

    return containerFindingsOf(JSON.parse(listed.body));
  } catch (error) {
    return containersUncheckedOf(
      `Docker did not list them (${error && error.message ? error.message : error})`,
    );
  }
};

// What OneUptime says of itself, asked with the key in the server-secrets volume.
const askServer = () => {
  const secret = secretOf("ONEUPTIME_SECRET");

  if (secret && !isShippedSecretValue(secret)) {
    return withDeadline(
      fetch(doctorUrl, {
        method: "POST",
        redirect: "manual",
        headers: { clusterkey: encodeURIComponent(secret) },
      }).then(async (response) => {
        const text = await response.text();
        let json = null;

        try {
          json = JSON.parse(text);
        } catch (_error) {
          json = null;
        }

        return { status: response.status, json: json };
      }),
      SERVER_TIMEOUT_MS,
    ).catch((error) => {
      return { error: (error && error.cause) || error };
    });
  }

  return Promise.resolve({ keyMissing: true });
};

// Pure: the line the doctor ends with, as npm run doctor's.
const summaryOf = (findings) => {
  const count = (level) => {
    return findings.filter((entry) => {
      return entry.level === level;
    }).length;
  };
  const things = (number) => {
    return `${number} ${number === 1 ? "thing" : "things"}`;
  };
  const toFix = count("fix");
  const toWarn = count("warn");

  if (toFix > 0 && toWarn > 0) {
    return `${things(toFix)} to fix, and ${toWarn} worth a look.`;
  }

  if (toFix > 0) {
    return `${things(toFix)} to fix.`;
  }

  if (toWarn > 0) {
    return `Nothing to fix. ${things(toWarn)} worth a look.`;
  }

  return uncheckedSummaryOf(findings) || "Everything looks right.";
};

// A finding's lines: its mark and what it says, then its fix, as npm run doctor prints them.
const linesOf = (entry) => {
  const lines = [`  ${MARKS[entry.level] || MARKS.warn} ${entry.message}`];

  for (const detail of entry.details || []) {
    lines.push(`        ${detail}`);
  }

  if (entry.fix) {
    lines.push(`      Fix: ${entry.fix}`);
  }

  return lines;
};

// Pure: the findings, worst first, each level in the order the checks ran.
const ordered = (findings) => {
  return LEVEL_ORDER.reduce((all, level) => {
    return all.concat(
      findings.filter((entry) => {
        return entry.level === level;
      }),
    );
  }, []);
};

// Pure: what --json prints (DoctorReport.schema.json).
const reportOf = (given) => {
  return doctorReportOf({
    tool: "quickstart-doctor",
    checkedAt: given.now,
    target: { kind: "docker-compose-quickstart", host: given.host },
    findings: given.findings,
    answer: given.answer,
    summary: summaryOf(given.findings),
    exitCode: given.exitCode,
  });
};

const USAGE = [
  "Checks a OneUptime started from compose.quickstart.yml, beside which you run it:",
  "",
  `  ${DOCTOR_COMMAND}               what is wrong, with the fix for each`,
  `  ${DOCTOR_COMMAND} --json        the run as one JSON document`,
  `  ${DOCTOR_COMMAND} --quiet       nothing when all is well`,
  `  ${DOCTOR_COMMAND} --exit-zero   exit 0 whatever it finds`,
  "",
  "With the containers' states too, given the Docker socket, read-only:",
  "",
  `  ${WITH_SOCKET_COMMAND}`,
].join("\n");

/*
 * Runs the checks and prints what they found: what --json, --quiet or
 * neither prints. Returns the exit code.
 */
const run = async (argv, given) => {
  const options = given || {};
  const say = options.log || console.log;
  const env = options.env || process.env;
  const asJson = argv.indexOf("--json") !== -1;
  const quiet = !asJson && argv.indexOf("--quiet") !== -1;
  const isExitZero = argv.indexOf("--exit-zero") !== -1;
  const host = String(env.HOST || "").trim() || null;
  const now = options.now || new Date();
  const unknown = argv.filter((arg) => {
    return OPTIONS.indexOf(arg) === -1;
  });

  if (argv.indexOf("--help") !== -1 || argv.indexOf("-h") !== -1) {
    say(USAGE);
    return 0;
  }

  if (unknown.length > 0) {
    const said = `${unknown.join(" ")} is not an option of the quickstart's doctor.`;
    const fix = `Run ${DOCTOR_COMMAND} --help for its options.`;

    if (asJson) {
      say(
        JSON.stringify(
          reportOf({
            now: now,
            host: host,
            findings: [finding("doctor-option-invalid", "fix", said, fix)],
            answer: null,
            exitCode: 2,
          }),
          null,
          2,
        ),
      );
    } else {
      say(`${said} ${fix}`);
    }

    return 2;
  }

  const stores = datastoresOf(env);
  const publicUrl = host
    ? `${String(env.HTTP_PROTOCOL || "http").trim()}://${host}`
    : null;
  const [postgres, valkey, clickhouse, ready, containers] = await Promise.all([
    connect(stores.postgres.host, stores.postgres.port),
    connect(stores.valkey.host, stores.valkey.port, "PING\r\n"),
    get({
      host: stores.clickhouse.host,
      port: stores.clickhouse.port,
      path: "/ping",
    }),
    get(readyUrl),
    checkContainers(),
  ]);
  // OneUptime is asked only when the app answers at all, ready or not.
  const response = ready.error ? null : await askServer();
  const findings = ordered(
    datastoreFindingsOf(stores, {
      postgres: postgres,
      valkey: valkey,
      clickhouse: clickhouse,
    })
      .concat(appFindingsOf(ready))
      .concat(response ? serverFindingsOf(response, publicUrl) : [])
      .concat(containers),
  );
  const code = findings.some((entry) => {
    return entry.level === "fix";
  })
    ? 1
    : 0;
  const exitCode = isExitZero ? 0 : code;

  if (asJson) {
    say(
      JSON.stringify(
        reportOf({
          now: now,
          host: host,
          findings: findings,
          answer: response && response.json ? response.json : null,
          exitCode: exitCode,
        }),
        null,
        2,
      ),
    );
    return exitCode;
  }

  if (quiet) {
    const lines = quietLinesOf(findings, summaryOf(findings), linesOf);

    if (lines.length > 0) {
      say(lines.join("\n"));
    }

    return exitCode;
  }

  say(`Checking this OneUptime${host ? ` at ${host}` : ""}:`);

  for (const entry of findings) {
    say(linesOf(entry).join("\n"));
  }

  say("");
  say(summaryOf(findings));

  if (
    findings.some((entry) => {
      return entry.level === "fix" || entry.level === "warn";
    })
  ) {
    say(`The Docker Compose guide has more: ${DOCS_URL}`);
  }

  return exitCode;
};

/*
 * Run as the quickstart's doctor service. Ends once it has said what it
 * found, even while a request it gave up on is still open.
 */
if (require.main === module) {
  run(process.argv.slice(2))
    .catch((error) => {
      console.log(
        `The doctor could not finish (${error && error.message ? error.message : error}).`,
      );
      return 2;
    })
    .then((code) => {
      process.stdout.write("", () => {
        process.exit(code);
      });
    });
}

module.exports = {
  COMPOSE,
  DOCTOR_COMMAND,
  WITH_SOCKET_COMMAND,
  MARKS,
  datastoresOf,
  datastoreFindingsOf,
  appFindingsOf,
  serverFixOf,
  serverFindingsOf,
  containerFindingsOf,
  containersUncheckedOf,
  summaryOf,
  linesOf,
  reportOf,
  run,
};
