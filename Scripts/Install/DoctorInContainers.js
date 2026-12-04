// What `npm run doctor` asks inside this install's containers when OneUptime
// is not ready at the ingress: the app's own diagnosis, then each datastore;
// and, always, the disk each datastore's volume is on.

const { CONFIG_FILE } = require("./Preflight");
const { gigabytes, listed } = require("./StartOutput");

/*
 * WHY
 *
 * The doctor asks the server for its own diagnosis (POST
 * /api/admin/health/doctor) through the ingress, with the cluster key from
 * config.env, once the ingress says OneUptime is ready. Readiness fails
 * whenever PostgreSQL or Valkey is out of the app's reach, which is when the
 * server's view matters most, and the endpoint is built to answer then: one
 * datastore down does not hide the rest. With the ingress stopped, the app
 * may be fine and still out of the doctor's reach (#12808).
 *
 * So when OneUptime is not ready at the ingress, the doctor asks the app
 * from inside its container, at 127.0.0.1 on the port it serves on, with the
 * key the container runs with, as HelmChart/Public/diagnose.sh does inside
 * the app pod. The key never leaves the container: the script that asks
 * reads it there, and prints the answer, never the key.
 *
 * When the app cannot answer - its container is not running, or it does not
 * answer inside it - the doctor checks each datastore from its own
 * container: whether PostgreSQL accepts config.env's DATABASE_PASSWORD, and
 * if not why (a refused password, no such database or user, too many
 * clients, not listening); whether Valkey answers and how full it is; and
 * whether ClickHouse answers. A datastore whose container is not running, or
 * fails its health check, is left to the services check, which shows its
 * log. A check that cannot run says so: it never says all is well.
 *
 * No secret goes on a command line, where any user of the server could read
 * it: DATABASE_PASSWORD reaches psql on standard input, and Valkey's
 * password is the one its container runs with.
 *
 * The free disk where each datastore keeps its data is read inside its
 * container too, with df on its data directory (#12825): that is the disk
 * its volume is on wherever it is - the disk Docker keeps everything on,
 * another one a bind mount or the volume's options put it on, or Docker
 * Desktop's virtual machine, whose disk this computer cannot read - with
 * no image to pull and no container to start.
 *
 * CommonJS with no dependencies and no syntax newer than Node.js 12, as the
 * other install scripts. Every effect is passed in: runCommand has
 * spawnSync's signature, its options taking `input` for standard input.
 */

const APP_SERVICE = "app";
const POSTGRES_SERVICE = "postgres";
const VALKEY_SERVICE = "valkey";
const CLICKHOUSE_SERVICE = "clickhouse";

// The line each script below prints its answer on starts with its mark.
const APP_ANSWER_MARK = "oneuptime-doctor-answer:";
const POSTGRES_MARK = "oneuptime-postgres:";
const VALKEY_MARK = "oneuptime-valkey:";
const CLICKHOUSE_MARK = "oneuptime-clickhouse:";

// How long the app has to answer: within the 30 seconds a command gets.
const APP_ANSWER_TIMEOUT_MS = 20 * 1000;
// How long psql waits for PostgreSQL to take the connection.
const POSTGRES_CONNECT_TIMEOUT_SECONDS = 5;
// From this share of its memory on, Valkey is full: it refuses writes.
const VALKEY_FULL_SHARE = 0.95;

// The page that shows how to change the password of a database that exists.
const CHANGE_PASSWORD_DOCS_URL =
  "https://oneuptime.com/docs/installation/docker-compose#change-the-database-password";

/*
 * The script the app container's own Node.js runs (`node -e`): it asks the
 * app at 127.0.0.1, on the port the container serves on (PORT), with the
 * key the container runs with (ONEUPTIME_SECRET), URI-encoded as every
 * caller sends it, and prints one line - the mark, then JSON: { status, body }
 * of the answer, { error } when none came, or { skipped: true } for a key the
 * app refuses from every caller (unset, "secret" or a please-change-this
 * placeholder, as EnvironmentConfig.isShippedSecretValue reads it). It never
 * prints the key. A string, not a function's source, so what runs in the
 * container is exactly what is written here.
 */
const appDoctorScript = (doctorPath) => {
  return [
    'const http = require("http");',
    "const say = (answer) => {",
    `  process.stdout.write(${JSON.stringify(APP_ANSWER_MARK)} + JSON.stringify(answer) + "\\n");`,
    "};",
    'const secret = process.env.ONEUPTIME_SECRET || "";',
    "const trimmed = secret.trim();",
    'if (trimmed === "" || trimmed === "secret" || trimmed.indexOf("please-change-this") !== -1) {',
    "  say({ skipped: true });",
    "} else {",
    "  let settled = false;",
    "  const finish = (answer) => {",
    "    if (!settled) {",
    "      settled = true;",
    "      say(answer);",
    "    }",
    "  };",
    "  const request = http.request(",
    "    {",
    '      host: "127.0.0.1",',
    "      port: Number(process.env.PORT) || 3002,",
    `      path: ${JSON.stringify(doctorPath)},`,
    '      method: "POST",',
    '      headers: { clusterkey: encodeURIComponent(secret), "Content-Length": "0" },',
    `      timeout: ${APP_ANSWER_TIMEOUT_MS},`,
    "    },",
    "    (response) => {",
    '      let body = "";',
    '      response.setEncoding("utf8");',
    '      response.on("data", (chunk) => {',
    "        if (body.length < 4 * 1024 * 1024) {",
    "          body += chunk;",
    "        }",
    "      });",
    '      response.on("end", () => {',
    "        finish({ status: response.statusCode, body: body });",
    "      });",
    "    },",
    "  );",
    '  request.on("timeout", () => {',
    "    request.destroy();",
    '    finish({ error: "ETIMEDOUT" });',
    "  });",
    '  request.on("error", (error) => {',
    '    finish({ error: (error && error.code) || "ERROR" });',
    "  });",
    "  request.end();",
    "}",
  ].join("\n");
};

/*
 * Run by sh in the postgres container. DATABASE_PASSWORD comes on standard
 * input; host, port, user and database are its arguments. It connects by
 * DATABASE_HOST, over the network as the app does: PostgreSQL trusts a
 * connection from inside its own container at 127.0.0.1, and would not ask
 * for the password at all.
 */
const POSTGRES_CHECK_SCRIPT = [
  "IFS= read -r PGPASSWORD",
  "export PGPASSWORD",
  `export PGCONNECT_TIMEOUT=${POSTGRES_CONNECT_TIMEOUT_SECONDS}`,
  'if said=$(psql -X -w -q -t -A -h "$1" -p "$2" -U "$3" -d "$4" -c "select 1" 2>&1); then',
  `  echo ${POSTGRES_MARK}accepted`,
  "else",
  `  echo ${POSTGRES_MARK}refused`,
  '  printf "%s\\n" "$said"',
  "fi",
].join("\n");

// Run by sh in the valkey container, with the password it runs with.
const VALKEY_CHECK_SCRIPT = [
  'if [ -n "$VALKEY_PASSWORD" ]; then REDISCLI_AUTH="$VALKEY_PASSWORD"; export REDISCLI_AUTH; fi',
  "if said=$(valkey-cli -h 127.0.0.1 INFO memory 2>&1); then",
  `  echo ${VALKEY_MARK}answered`,
  "else",
  `  echo ${VALKEY_MARK}failed`,
  "fi",
  'printf "%s\\n" "$said"',
].join("\n");

// Run by sh in the clickhouse container: its own health check's request.
const CLICKHOUSE_CHECK_SCRIPT = [
  "if said=$(wget -q -O - http://127.0.0.1:8123/ping 2>&1); then",
  `  echo ${CLICKHOUSE_MARK}answered`,
  "else",
  `  echo ${CLICKHOUSE_MARK}failed`,
  "fi",
  'printf "%s\\n" "$said"',
].join("\n");

const execIn = (service, args) => {
  return ["compose", "exec", "-T", service].concat(args);
};

// The lines of a command's output, trimmed, without the blank ones.
const linesOf = (output) => {
  return String(output || "")
    .split("\n")
    .map((line) => {
      return line.trim();
    })
    .filter(Boolean);
};

/*
 * What a check printed: the word after its mark ("accepted"), and the lines
 * after that line, the datastore's own words. Null when no line has the
 * mark: the check did not run.
 */
const markedAnswerOf = (output, mark) => {
  const lines = linesOf(output);
  let at = -1;

  for (let index = lines.length - 1; index >= 0; index -= 1) {
    if (lines[index].indexOf(mark) === 0) {
      at = index;
      break;
    }
  }

  if (at === -1) {
    return null;
  }

  return { word: lines[at].slice(mark.length), said: lines.slice(at + 1) };
};

// Why a check did not run, in a few words: Docker's own, as a rule.
const whyNotRunOf = (result) => {
  if (!result) {
    return "it did not run";
  }

  if (result.error) {
    const code = result.error.code || result.error.message || result.error;

    return code === "ETIMEDOUT"
      ? "it did not finish in time"
      : `it did not run: ${code}`;
  }

  const said = linesOf(result.stderr).concat(linesOf(result.stdout))[0];

  if (said) {
    return said.length > 200 ? `${said.slice(0, 200)}...` : said;
  }

  return `it ended with exit code ${result.status}`;
};

/*
 * Pure: what the app answered, from what appDoctorScript printed:
 * { status, body, json }, { error } or { skipped: true }. Null when it
 * printed no answer: the container could not run it.
 */
const appAnswerOf = (result) => {
  if (!result || result.error) {
    return null;
  }

  const answered = markedAnswerOf(result.stdout, APP_ANSWER_MARK);

  if (!answered) {
    return null;
  }

  let answer;

  try {
    answer = JSON.parse(answered.word);
  } catch (_error) {
    return null;
  }

  if (!answer || typeof answer !== "object") {
    return null;
  }

  if (answer.skipped === true) {
    return { skipped: true };
  }

  if (typeof answer.error === "string") {
    return { error: answer.error };
  }

  if (typeof answer.status !== "number") {
    return null;
  }

  const body = String(answer.body || "");
  let json = null;

  try {
    json = JSON.parse(body);
  } catch (_error) {
    json = null;
  }

  return { status: answer.status, body: body, json: json };
};

/*
 * The app's own diagnosis, asked inside its container: as appAnswerOf. The
 * command line holds the script and the path, never the key.
 */
const askTheApp = (runCommand, doctorPath) => {
  return appAnswerOf(
    runCommand(
      "docker",
      execIn(APP_SERVICE, ["node", "-e", appDoctorScript(doctorPath)]),
    ),
  );
};

// config.env's connection to PostgreSQL, with the defaults Compose ships.
const databaseOf = (settings) => {
  const valueOf = (name, fallback) => {
    return String(settings.get(name) || "").trim() || fallback;
  };

  return {
    host: valueOf("DATABASE_HOST", POSTGRES_SERVICE),
    port: valueOf("DATABASE_PORT", "5432"),
    user: valueOf("DATABASE_USERNAME", "postgres"),
    name: valueOf("DATABASE_NAME", "oneuptimedb"),
    password: String(settings.get("DATABASE_PASSWORD") || ""),
  };
};

/*
 * What PostgreSQL said when it refused, most telling first: each a reason
 * the findings below say in words.
 */
const POSTGRES_REFUSALS = [
  { reason: "password", pattern: /password authentication failed/i },
  { reason: "no-password", pattern: /no password supplied/i },
  {
    reason: "too-many-clients",
    pattern: /too many clients|remaining connection slots are reserved/i,
  },
  { reason: "no-database", pattern: /database "[^"]*" does not exist/i },
  { reason: "no-user", pattern: /role "[^"]*" does not exist/i },
  {
    reason: "starting",
    pattern:
      /the database system is (starting up|in recovery mode|not yet accepting connections)/i,
  },
  {
    reason: "shutting-down",
    pattern: /the database system is shutting down/i,
  },
  {
    reason: "unresolved",
    pattern:
      /could not translate host name|name or service not known|temporary failure in name resolution/i,
  },
  { reason: "timeout", pattern: /timeout expired/i },
  {
    reason: "not-listening",
    pattern: /connection refused|no route to host|could not connect to server/i,
  },
];

// A line psql printed, without its "psql: error: " and with single spaces.
const psqlLineOf = (line) => {
  return line
    .replace(/^psql:\s*(error:\s*)?/i, "")
    .replace(/\s+/g, " ")
    .trim();
};

/*
 * Pure: what the PostgreSQL check found, from what POSTGRES_CHECK_SCRIPT
 * printed: { outcome: "accepted" }, { outcome: "refused", reason, said }
 * or { outcome: "unchecked", why }.
 */
const postgresAnswerOf = (result) => {
  const answered =
    result && !result.error
      ? markedAnswerOf(result.stdout, POSTGRES_MARK)
      : null;

  if (answered && answered.word === "accepted") {
    return { outcome: "accepted" };
  }

  if (!answered || answered.word !== "refused") {
    return { outcome: "unchecked", why: whyNotRunOf(result) };
  }

  const said = answered.said.map(psqlLineOf).filter(Boolean);
  const text = said.join("\n");
  const known = POSTGRES_REFUSALS.find((entry) => {
    return entry.pattern.test(text);
  });
  const telling = known
    ? said.find((line) => {
        return known.pattern.test(line);
      })
    : said[said.length - 1];

  return {
    outcome: "refused",
    reason: known ? known.reason : "other",
    said: telling || "",
  };
};

// Whether PostgreSQL takes config.env's DATABASE_PASSWORD, asked in its container.
const checkPostgres = (runCommand, settings) => {
  const database = databaseOf(settings);

  return postgresAnswerOf(
    runCommand(
      "docker",
      execIn(POSTGRES_SERVICE, [
        "sh",
        "-c",
        POSTGRES_CHECK_SCRIPT,
        "oneuptime-doctor",
        database.host,
        database.port,
        database.user,
        database.name,
      ]),
      { input: `${database.password}\n` },
    ),
  );
};

/*
 * Pure: what to say of the PostgreSQL check. Whether PostgreSQL accepts
 * DATABASE_PASSWORD is said either way, as a note when it does: the app
 * cannot answer, and this rules its database in or out.
 */
const postgresFindings = (answer, settings, finding) => {
  const database = databaseOf(settings);
  const where = `${database.host}:${database.port}`;
  const bundled = database.host === POSTGRES_SERVICE;
  const its = bundled ? "PostgreSQL" : `The PostgreSQL at ${where}`;
  const readLog = bundled
    ? "Read its log with npm run logs --services=postgres."
    : `Check that the PostgreSQL at ${where} runs, and that this server can reach it.`;
  const details = answer.said ? [answer.said] : [];
  const fixOf = {
    password: bundled
      ? `PostgreSQL keeps the password it was created with: put that one back in DATABASE_PASSWORD, or change it in PostgreSQL and in ${CONFIG_FILE} together, as ${CHANGE_PASSWORD_DOCS_URL} shows. Then run npm start.`
      : `Set DATABASE_PASSWORD in ${CONFIG_FILE} to the password of ${database.user} on ${database.host}, then run npm start.`,
    database: bundled
      ? `Set DATABASE_NAME in ${CONFIG_FILE} back to the database PostgreSQL was created with, then run npm start.`
      : `Create the database ${database.name} on ${database.host}, or set DATABASE_NAME in ${CONFIG_FILE} to the one OneUptime uses, then run npm start.`,
    user: bundled
      ? `Set DATABASE_USERNAME in ${CONFIG_FILE} back to the user PostgreSQL was created with, then run npm start.`
      : `Set DATABASE_USERNAME in ${CONFIG_FILE} to a user of the PostgreSQL at ${database.host}, then run npm start.`,
    listening:
      bundled && database.port !== "5432"
        ? `The bundled PostgreSQL listens on port 5432: set DATABASE_PORT in ${CONFIG_FILE} to 5432, then run npm start.`
        : readLog,
  };

  if (answer.outcome === "accepted") {
    return [
      finding(
        "postgres-password-accepted",
        "note",
        `${its} accepts the DATABASE_PASSWORD in ${CONFIG_FILE}, so the app can sign in to its database.`,
      ),
    ];
  }

  if (answer.outcome === "unchecked") {
    return [
      finding(
        "postgres-password-unchecked",
        "note",
        `The doctor could not check whether PostgreSQL accepts the DATABASE_PASSWORD in ${CONFIG_FILE}: ${answer.why}.`,
      ),
    ];
  }

  const refusals = {
    password: [
      "postgres-password-refused",
      "fix",
      `${its} refuses the DATABASE_PASSWORD in ${CONFIG_FILE}, so OneUptime cannot use its database.`,
      fixOf.password,
    ],
    "no-password": [
      "postgres-password-empty",
      "fix",
      `DATABASE_PASSWORD in ${CONFIG_FILE} is empty, and ${bundled ? "PostgreSQL" : `the PostgreSQL at ${where}`} asks for a password, so OneUptime cannot use its database.`,
      fixOf.password,
    ],
    "too-many-clients": [
      "postgres-too-many-connections",
      "fix",
      `${its} refuses new connections: it already has as many as it allows, so OneUptime cannot connect.`,
      bundled
        ? "Restart it with npm run stop, then npm start, which closes the connections it holds. If it happens again, raise POSTGRES_MAX_CONNECTIONS in " +
          `${CONFIG_FILE} (500 unless set), then run npm start.`
        : `Close the connections something else holds on ${database.host}, or raise its max_connections.`,
    ],
    "no-database": [
      "postgres-database-missing",
      "fix",
      `${its} has no database ${database.name}, the DATABASE_NAME in ${CONFIG_FILE}, so OneUptime cannot use it.`,
      fixOf.database,
    ],
    "no-user": [
      "postgres-user-missing",
      "fix",
      `${its} has no user ${database.user}, the DATABASE_USERNAME in ${CONFIG_FILE}, so OneUptime cannot sign in to it.`,
      fixOf.user,
    ],
    starting: [
      "postgres-starting",
      "warn",
      `${its} is still starting, or recovering after it stopped, so it does not take connections yet.`,
      `Wait a minute, then run npm run doctor again.${bundled ? " npm run logs --services=postgres shows how far it is." : ""}`,
    ],
    "shutting-down": [
      "postgres-shutting-down",
      "warn",
      `${its} is shutting down, so it does not take connections.`,
      bundled
        ? "Once it has stopped, run npm start to start it again."
        : `Start the PostgreSQL at ${where} again.`,
    ],
    unresolved: [
      "postgres-host-unresolved",
      "fix",
      `DATABASE_HOST in ${CONFIG_FILE}, ${database.host}, is a name OneUptime's containers cannot resolve, so OneUptime cannot reach its database.`,
      `Set DATABASE_HOST in ${CONFIG_FILE} to postgres for the bundled PostgreSQL, or to an address of your PostgreSQL that this server can reach, then run npm start.`,
    ],
    timeout: [
      "postgres-not-answering",
      "fix",
      `${bundled ? "PostgreSQL" : "The PostgreSQL"} at ${where}, the DATABASE_HOST and DATABASE_PORT in ${CONFIG_FILE}, does not answer within ${POSTGRES_CONNECT_TIMEOUT_SECONDS} seconds, so OneUptime cannot use its database.`,
      fixOf.listening,
    ],
    "not-listening": [
      "postgres-not-listening",
      "fix",
      `Nothing takes connections at ${where}, the DATABASE_HOST and DATABASE_PORT in ${CONFIG_FILE}, so OneUptime cannot reach its database.`,
      fixOf.listening,
    ],
    other: [
      "postgres-refused",
      "warn",
      `The doctor could not tell whether PostgreSQL accepts the DATABASE_PASSWORD in ${CONFIG_FILE}: it refused the connection for another reason.`,
      readLog,
    ],
  };
  // [id (#12821), level, message, fix]
  const said = refusals[answer.reason] || refusals.other;

  return [finding(said[0], said[1], said[2], said[3], details)];
};

// Pure: a field of Valkey's INFO, or null.
const infoFieldOf = (lines, name) => {
  const prefix = `${name}:`;
  const line = lines.find((entry) => {
    return entry.indexOf(prefix) === 0;
  });

  return line ? line.slice(prefix.length).trim() : null;
};

/*
 * Pure: what the Valkey check found, from what VALKEY_CHECK_SCRIPT printed:
 * { outcome: "answered", used, max, usedText, maxText },
 * { outcome: "failed", said } or { outcome: "unchecked", why }.
 */
const valkeyAnswerOf = (result) => {
  const answered =
    result && !result.error ? markedAnswerOf(result.stdout, VALKEY_MARK) : null;

  if (!answered) {
    return { outcome: "unchecked", why: whyNotRunOf(result) };
  }

  const used = Number(infoFieldOf(answered.said, "used_memory"));
  const max = Number(infoFieldOf(answered.said, "maxmemory"));

  if (answered.word !== "answered" || !Number.isFinite(used)) {
    return {
      outcome: "failed",
      said: answered.said[answered.said.length - 1] || "",
    };
  }

  return {
    outcome: "answered",
    used: used,
    max: Number.isFinite(max) ? max : 0,
    usedText: infoFieldOf(answered.said, "used_memory_human") || `${used}B`,
    maxText: infoFieldOf(answered.said, "maxmemory_human") || `${max}B`,
  };
};

const checkValkey = (runCommand) => {
  return valkeyAnswerOf(
    runCommand(
      "docker",
      execIn(VALKEY_SERVICE, ["sh", "-c", VALKEY_CHECK_SCRIPT]),
    ),
  );
};

// Pure: what to say of the Valkey check.
const valkeyFindings = (answer, finding) => {
  if (answer.outcome === "unchecked") {
    return [
      finding(
        "valkey-unchecked",
        "note",
        `The doctor could not check Valkey from inside its container: ${answer.why}.`,
      ),
    ];
  }

  if (answer.outcome === "failed") {
    return [
      finding(
        "valkey",
        "fix",
        "Valkey does not answer inside its container, so OneUptime cannot queue its work.",
        "Read its log with npm run logs --services=valkey.",
        answer.said ? [answer.said] : [],
      ),
    ];
  }

  if (answer.max > 0 && answer.used >= answer.max * VALKEY_FULL_SHARE) {
    return [
      finding(
        "valkey-memory",
        "fix",
        `Valkey is full: it holds ${answer.usedText} of the ${answer.maxText} it may use (VALKEY_MAX_MEMORY), so it refuses new jobs and telemetry.`,
        `If the server has memory to spare, raise VALKEY_MAX_MEMORY in ${CONFIG_FILE}, then run npm start.`,
      ),
    ];
  }

  return [
    finding(
      "valkey-ok",
      "ok",
      answer.max > 0
        ? `Valkey answers, and holds ${answer.usedText} of the ${answer.maxText} it may use.`
        : `Valkey answers, and holds ${answer.usedText}.`,
    ),
  ];
};

/*
 * Pure: what the ClickHouse check found, from what CLICKHOUSE_CHECK_SCRIPT
 * printed: { outcome: "answered" }, { outcome: "failed", said } or
 * { outcome: "unchecked", why }.
 */
const clickhouseAnswerOf = (result) => {
  const answered =
    result && !result.error
      ? markedAnswerOf(result.stdout, CLICKHOUSE_MARK)
      : null;

  if (!answered) {
    return { outcome: "unchecked", why: whyNotRunOf(result) };
  }

  if (answered.word === "answered") {
    return { outcome: "answered" };
  }

  return {
    outcome: "failed",
    said: answered.said[answered.said.length - 1] || "",
  };
};

const checkClickhouse = (runCommand) => {
  return clickhouseAnswerOf(
    runCommand(
      "docker",
      execIn(CLICKHOUSE_SERVICE, ["sh", "-c", CLICKHOUSE_CHECK_SCRIPT]),
    ),
  );
};

// Pure: what to say of the ClickHouse check.
const clickhouseFindings = (answer, finding) => {
  if (answer.outcome === "unchecked") {
    return [
      finding(
        "clickhouse-unchecked",
        "note",
        `The doctor could not check ClickHouse from inside its container: ${answer.why}.`,
      ),
    ];
  }

  if (answer.outcome === "failed") {
    return [
      finding(
        "clickhouse",
        "fix",
        "ClickHouse does not answer inside its container, so OneUptime cannot store or show telemetry.",
        "Read its log with npm run logs --services=clickhouse.",
        answer.said ? [answer.said] : [],
      ),
    ];
  }

  return [finding("clickhouse-ok", "ok", "ClickHouse answers.")];
};

/*
 * When the app cannot answer: each datastore, checked from its own
 * container. `services` are the install's services; `healthy`, those whose
 * container runs and passes its health check (a datastore that does not is
 * the services check's to say, with its log).
 */
/*
 * Where each datastore keeps its data inside its container: the target of
 * its volume in docker-compose.yml.
 */
const DATA_DIRECTORIES = {
  [POSTGRES_SERVICE]: "/var/lib/postgresql/data",
  [CLICKHOUSE_SERVICE]: "/var/lib/clickhouse",
  [VALKEY_SERVICE]: "/data",
};

/*
 * How to free space on a nearly full disk: the images no container uses,
 * earlier OneUptime versions' among them, which `docker system prune`
 * without -a leaves (it removes only the images no tag names). Never a
 * volume: OneUptime's data is in its volumes.
 */
const FREE_DISK_FIX =
  "Free up space: docker image prune -a --filter until=168h removes the images no container uses that are more than a week old, such as those of earlier OneUptime versions, and docker system prune -a removes every image, stopped container and network no container uses. Neither removes a volume, where OneUptime keeps its data: never add --volumes.";

/*
 * Pure: the disk `df -Pk <path>` (POSIX output, 1024-byte blocks) names:
 * { filesystem, totalBytes, freeBytes }, or null for anything else.
 */
const diskOf = (output) => {
  const lines = String(output || "")
    .trim()
    .split("\n");
  const fields = (lines[lines.length - 1] || "").trim().split(/\s+/);

  if (
    lines.length < 2 ||
    fields.length < 6 ||
    !/^\d+$/.test(fields[1]) ||
    !/^\d+$/.test(fields[3])
  ) {
    return null;
  }

  return {
    filesystem: fields[0],
    totalBytes: Number(fields[1]) * 1024,
    freeBytes: Number(fields[3]) * 1024,
  };
};

/*
 * The disk each running datastore's volume is on, read with df inside its
 * container: [{ service, disk }] in the order of DATA_DIRECTORIES, disk
 * null when df did not answer there.
 */
const volumeDisksOf = (runCommand, runningServices) => {
  return Object.keys(DATA_DIRECTORIES)
    .filter((service) => {
      return runningServices.indexOf(service) !== -1;
    })
    .map((service) => {
      const result = runCommand("docker", [
        "compose",
        "exec",
        "-T",
        service,
        "df",
        "-Pk",
        DATA_DIRECTORIES[service],
      ]);

      return {
        service: service,
        disk:
          result && !result.error && result.status === 0
            ? diskOf(result.stdout)
            : null,
      };
    });
};

/*
 * Pure: free disk where each datastore's volume is (volumeDisksOf).
 * `rootDisk` is the disk at Docker's root directory, which the doctor
 * checks on its own, or null when this computer cannot read it, as on
 * Docker Desktop. A volume on another disk - a bind mount, a volume's
 * options, Docker Desktop's virtual machine - is checked as that one is,
 * the volumes on one disk together, below `minimumFreeBytes` something to
 * fix. When no disk could be read, a note says so: free disk is never left
 * unsaid.
 */
const volumeDiskFindings = (
  rootDisk,
  rootDirectory,
  volumeDisks,
  minimumFreeBytes,
  finding,
) => {
  // One disk: the same size, and the same name or as good as the same free space.
  const sameDisk = (one, other) => {
    return (
      one.totalBytes === other.totalBytes &&
      (one.filesystem === other.filesystem ||
        Math.abs(one.freeBytes - other.freeBytes) < one.totalBytes / 100)
    );
  };
  const disks = [];

  for (const entry of volumeDisks) {
    if (!entry.disk || (rootDisk && sameDisk(entry.disk, rootDisk))) {
      continue;
    }

    const known = disks.find((disk) => {
      return sameDisk(disk.disk, entry.disk);
    });

    if (known) {
      known.volumes.push(entry.service);
    } else {
      disks.push({ disk: entry.disk, volumes: [entry.service] });
    }
  }

  if (!rootDisk && disks.length === 0) {
    return [
      finding(
        "disk-unchecked",
        "note",
        `Free disk could not be checked: Docker keeps its images and data at ${rootDirectory || "a path"} this computer cannot read, as Docker Desktop does inside its virtual machine, and no OneUptime database runs to read it from. On Docker Desktop, Settings > Resources shows how much disk Docker may use.`,
      ),
    ];
  }

  return disks.map((entry) => {
    const volumes = `the ${listed(entry.volumes)} ${entry.volumes.length === 1 ? "volume is" : "volumes are"} on`;

    if (entry.disk.freeBytes < minimumFreeBytes) {
      return finding(
        { id: "disk-low", component: entry.volumes.join(", ") },
        "fix",
        `The disk ${volumes} is nearly full: ${Math.round(entry.disk.freeBytes / (1000 * 1000))} MB free. The databases stop when it fills.`,
        rootDisk
          ? FREE_DISK_FIX
          : `${FREE_DISK_FIX} On Docker Desktop, Settings > Resources sets how much disk Docker may use.`,
      );
    }

    return finding(
      { id: "disk-ok", component: entry.volumes.join(", ") },
      "ok",
      `${gigabytes(entry.disk.freeBytes)} free on the disk ${volumes}.`,
    );
  });
};

const datastoreFindings = (
  runCommand,
  settings,
  services,
  healthy,
  finding,
) => {
  let findings = [];
  const isHealthy = (service) => {
    return healthy.indexOf(service) !== -1;
  };

  if (isHealthy(POSTGRES_SERVICE)) {
    findings = findings.concat(
      postgresFindings(checkPostgres(runCommand, settings), settings, finding),
    );
  } else if (services.indexOf(POSTGRES_SERVICE) === -1) {
    findings.push(
      finding(
        "postgres-password-unchecked",
        "note",
        `The doctor could not check whether PostgreSQL accepts the DATABASE_PASSWORD in ${CONFIG_FILE}: this install runs no postgres container to check it from.`,
      ),
    );
  }

  if (isHealthy(VALKEY_SERVICE)) {
    findings = findings.concat(
      valkeyFindings(checkValkey(runCommand), finding),
    );
  }

  if (isHealthy(CLICKHOUSE_SERVICE)) {
    findings = findings.concat(
      clickhouseFindings(checkClickhouse(runCommand), finding),
    );
  }

  return findings;
};

module.exports = {
  APP_SERVICE,
  APP_ANSWER_MARK,
  POSTGRES_MARK,
  VALKEY_MARK,
  CLICKHOUSE_MARK,
  POSTGRES_CHECK_SCRIPT,
  VALKEY_CHECK_SCRIPT,
  CLICKHOUSE_CHECK_SCRIPT,
  CHANGE_PASSWORD_DOCS_URL,
  appDoctorScript,
  appAnswerOf,
  askTheApp,
  databaseOf,
  postgresAnswerOf,
  postgresFindings,
  valkeyAnswerOf,
  valkeyFindings,
  clickhouseAnswerOf,
  clickhouseFindings,
  datastoreFindings,
  DATA_DIRECTORIES,
  FREE_DISK_FIX,
  diskOf,
  volumeDisksOf,
  volumeDiskFindings,
};
