"use strict";

/**
 * What `npm run doctor` asks inside the containers when OneUptime is not
 * ready at the ingress (Scripts/Install/DoctorInContainers.js, #12808): the
 * app's own diagnosis, asked with the key the app container runs with, and
 * each datastore, asked from its own container.
 *
 * The scripts that run inside the containers run here for real: the app's
 * against a stand-in app on 127.0.0.1, and the datastores' against stand-in
 * psql, valkey-cli and wget, which record what they were given. Nothing here
 * starts Docker.
 */

const fs = require("fs");
const http = require("http");
const os = require("os");
const path = require("path");
const { spawn, spawnSync } = require("child_process");
const {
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
} = require("../../Scripts/Install/DoctorInContainers");
const {
  DOCTOR_PATH,
  MINIMUM_FREE_DISK_TO_RUN_BYTES,
  finding,
} = require("../../Scripts/Install/Doctor");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");

const ROOT_PACKAGE = JSON.parse(
  fs.readFileSync(path.join(__dirname, "..", "..", "package.json"), "utf8"),
);

const KEY = "a+b/c=d@e&f%g-ä-0123456789abcdef";
const PASSWORD = "p4ss word with $ and 'quotes\" and \\ too";

const settingsOf = (lines) => {
  return readSettings(lines.join("\n"));
};

const ok = (stdout) => {
  return { status: 0, stdout: stdout, stderr: "" };
};

// Runs `node -e script` with `env` and resolves { code, stdout, stderr }, without blocking the stand-in.
const runNode = (script, env) => {
  return new Promise((resolve) => {
    const child = spawn(process.execPath, ["-e", script], {
      env: Object.assign({ PATH: process.env.PATH }, env),
    });
    let stdout = "";
    let stderr = "";

    child.stdout.on("data", (chunk) => {
      stdout += chunk;
    });
    child.stderr.on("data", (chunk) => {
      stderr += chunk;
    });
    child.on("close", (code) => {
      resolve({ code: code, stdout: stdout, stderr: stderr });
    });
  });
};

describe("the app's own diagnosis, asked inside its container", () => {
  let server;
  let port;
  const seen = [];
  let answer = { status: 200, body: JSON.stringify({ findings: [] }) };

  beforeAll(async () => {
    server = http.createServer((req, res) => {
      let body = "";
      req.on("data", (chunk) => {
        body += chunk;
      });
      req.on("end", () => {
        seen.push({
          method: req.method,
          url: req.url,
          clusterkey: req.headers.clusterkey,
          contentLength: req.headers["content-length"],
          body: body,
        });
        res.writeHead(answer.status, { "content-type": "application/json" });
        res.end(answer.body);
      });
    });
    await new Promise((resolve) => {
      server.listen(0, "127.0.0.1", resolve);
    });
    port = server.address().port;
  });

  afterAll(async () => {
    await new Promise((resolve) => {
      server.close(resolve);
    });
  });

  beforeEach(() => {
    seen.length = 0;
    answer = { status: 200, body: JSON.stringify({ findings: [] }) };
  });

  test("it POSTs to the doctor's path at 127.0.0.1 on PORT, with the container's key URI-encoded, and prints the answer, never the key", async () => {
    answer = {
      status: 200,
      body: JSON.stringify({ findings: [{ level: "fix", sentence: "x" }] }),
    };

    const result = await runNode(appDoctorScript(), {
      PORT: String(port),
      ONEUPTIME_SECRET: KEY,
    });

    expect(result.code).toBe(0);
    expect(seen).toEqual([
      {
        method: "POST",
        url: DOCTOR_PATH,
        clusterkey: encodeURIComponent(KEY),
        contentLength: "0",
        body: "",
      },
    ]);
    expect(result.stdout).not.toContain(KEY);
    expect(result.stdout).not.toContain(encodeURIComponent(KEY));
    expect(appAnswerOf(ok(result.stdout))).toEqual({
      status: 200,
      body: answer.body,
      json: { findings: [{ level: "fix", sentence: "x" }] },
    });
  });

  test("the answer it prints is whatever the app answered: a refusal, or a version without the endpoint", async () => {
    answer = { status: 404, body: "Not Found" };

    const result = await runNode(appDoctorScript(), {
      PORT: String(port),
      ONEUPTIME_SECRET: KEY,
    });

    expect(appAnswerOf(ok(result.stdout))).toEqual({
      status: 404,
      body: "Not Found",
      json: null,
    });
  });

  test.each(["", "   ", "secret", "please-change-this-to-random-value"])(
    "a key the app refuses from every caller (%p) is never sent: it says so",
    async (key) => {
      const result = await runNode(appDoctorScript(), {
        PORT: String(port),
        ONEUPTIME_SECRET: key,
      });

      expect(seen).toEqual([]);
      expect(appAnswerOf(ok(result.stdout))).toEqual({ skipped: true });
    },
  );

  /*
   * #13114: the app reads its key from the file ONEUPTIME_SECRET_FILE names
   * when it is set, which wins over ONEUPTIME_SECRET (#12881). The script
   * reads the same file, and its answer names it, so the doctor names it.
   */
  describe("with the key in the file ONEUPTIME_SECRET_FILE names", () => {
    let folder;

    beforeAll(() => {
      folder = fs.mkdtempSync(path.join(os.tmpdir(), "app-doctor-key-file-"));
    });

    afterAll(() => {
      fs.rmSync(folder, { recursive: true, force: true });
    });

    test("it presents the key in the file, not ONEUPTIME_SECRET, and names the file", async () => {
      const file = path.join(folder, "oneuptime-secret");
      fs.writeFileSync(file, `${KEY}\n`);

      const result = await runNode(appDoctorScript(), {
        PORT: String(port),
        ONEUPTIME_SECRET: "another-key",
        ONEUPTIME_SECRET_FILE: file,
      });

      expect(
        seen.map((entry) => {
          return entry.clusterkey;
        }),
      ).toEqual([encodeURIComponent(KEY)]);
      expect(result.stdout).not.toContain(encodeURIComponent(KEY));
      expect(appAnswerOf(ok(result.stdout))).toEqual({
        keyFile: file,
        status: 200,
        body: answer.body,
        json: { findings: [] },
      });
    });

    test("a file it cannot read: nothing is sent, and the answer says why", async () => {
      const missing = path.join(folder, "missing");

      const result = await runNode(appDoctorScript(), {
        PORT: String(port),
        ONEUPTIME_SECRET: KEY,
        ONEUPTIME_SECRET_FILE: missing,
      });

      expect(seen).toEqual([]);
      expect(appAnswerOf(ok(result.stdout))).toEqual({
        skipped: true,
        keyFile: missing,
        keyFileError: "ENOENT",
      });
    });

    test("a blank ONEUPTIME_SECRET_FILE is none, as the app reads it: ONEUPTIME_SECRET is presented", async () => {
      const result = await runNode(appDoctorScript(), {
        PORT: String(port),
        ONEUPTIME_SECRET: KEY,
        ONEUPTIME_SECRET_FILE: "  ",
      });

      expect(
        seen.map((entry) => {
          return entry.clusterkey;
        }),
      ).toEqual([encodeURIComponent(KEY)]);
      expect(appAnswerOf(ok(result.stdout))).toEqual({
        status: 200,
        body: answer.body,
        json: { findings: [] },
      });
    });
  });

  test("nothing listening on PORT: the error, as a code", async () => {
    const closed = http.createServer();
    await new Promise((resolve) => {
      closed.listen(0, "127.0.0.1", resolve);
    });
    const closedPort = closed.address().port;
    await new Promise((resolve) => {
      closed.close(resolve);
    });

    const result = await runNode(appDoctorScript(), {
      PORT: String(closedPort),
      ONEUPTIME_SECRET: KEY,
    });

    expect(appAnswerOf(ok(result.stdout))).toEqual({ error: "ECONNREFUSED" });
  });

  /*
   * An app that takes the request and never answers - a datastore hanging,
   * say - is given up on by a timer, not a signal on the request, which
   * ClusterKeyGuard holds to its method, headers and redirect: the error,
   * and the script ends. Here with its 20 seconds cut to a fifth of one.
   */
  test("an app that never answers: ETIMEDOUT once the wait is over, and the script ends", async () => {
    const script = appDoctorScript();
    const wait = "const ANSWER_TIMEOUT_MS = 20 * 1000;";

    expect(script.split(wait)).toHaveLength(2);

    const hanging = http.createServer(() => {});
    await new Promise((resolve) => {
      hanging.listen(0, "127.0.0.1", resolve);
    });

    try {
      const result = await runNode(
        script.replace(wait, "const ANSWER_TIMEOUT_MS = 200;"),
        { PORT: String(hanging.address().port), ONEUPTIME_SECRET: KEY },
      );

      expect(result.code).toBe(0);
      expect(appAnswerOf(ok(result.stdout))).toEqual({ error: "ETIMEDOUT" });
    } finally {
      hanging.closeAllConnections();
      await new Promise((resolve) => {
        hanging.close(resolve);
      });
    }
  });

  test("askTheApp runs the distroless oneuptime binary in the app container; the command line holds no key", () => {
    const calls = [];
    const answerLine = `${APP_ANSWER_MARK}${JSON.stringify({ status: 200, body: "{}" })}\n`;
    const result = askTheApp((command, args, options) => {
      calls.push({ command: command, args: args, options: options });
      return ok(`some warning first\n${answerLine}`);
    });

    expect(result).toEqual({ status: 200, body: "{}", json: {} });
    expect(calls).toHaveLength(1);
    expect(calls[0].command).toBe("docker");
    expect(calls[0].args).toEqual([
      "compose",
      "exec",
      "-T",
      "app",
      "oneuptime",
      "in-container",
      "doctor",
    ]);
    expect(calls[0].options).toBeUndefined();
  });

  test("askTheApp falls back to Node.js only when an older app image lacks the oneuptime binary", () => {
    const calls = [];
    const answerLine = `${APP_ANSWER_MARK}${JSON.stringify({ status: 200, body: "{}" })}\n`;
    const result = askTheApp((command, args, options) => {
      calls.push({ command: command, args: args, options: options });
      if (calls.length === 1) {
        return {
          status: 127,
          stdout: "",
          stderr:
            'OCI runtime exec failed: exec: "oneuptime": executable file not found in $PATH',
        };
      }
      return ok(answerLine);
    });

    expect(result).toEqual({ status: 200, body: "{}", json: {} });
    expect(calls).toHaveLength(2);
    expect(calls[0].args.slice(4)).toEqual([
      "oneuptime",
      "in-container",
      "doctor",
    ]);
    expect(calls[1].args.slice(0, 6)).toEqual([
      "compose",
      "exec",
      "-T",
      "app",
      "node",
      "-e",
    ]);
    expect(calls[1].args[6]).toBe(appDoctorScript());
  });

  test("no answer printed - the container could not run it - is no answer", () => {
    expect(appAnswerOf(null)).toBeNull();
    expect(
      appAnswerOf({ error: new Error("spawnSync docker ETIMEDOUT") }),
    ).toBe(null);
    expect(
      appAnswerOf({
        status: 1,
        stdout: "",
        stderr: 'service "app" is not running',
      }),
    ).toBeNull();
    expect(appAnswerOf(ok(`${APP_ANSWER_MARK}not json\n`))).toBeNull();
  });
});

/*
 * A folder with stand-ins for the commands a check runs, each recording its
 * arguments and the variables it reads, then answering as `script` says.
 */
const standIns = (commands) => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "doctor-stand-in-"));

  for (const name of Object.keys(commands)) {
    const file = path.join(directory, name);
    fs.writeFileSync(file, `#!/bin/sh\n${commands[name]}\n`);
    fs.chmodSync(file, 0o755);
  }

  return directory;
};

// Runs a check's script with sh as `docker compose exec` would, with stand-ins first on PATH.
const runCheck = (script, args, options) => {
  const given = options || {};

  return spawnSync("sh", ["-c", script].concat(args), {
    encoding: "utf8",
    input: given.input,
    env: Object.assign(
      { PATH: `${given.directory}:${process.env.PATH}` },
      given.env || {},
    ),
  });
};

describe("the PostgreSQL check, run by sh in the postgres container", () => {
  let directory;

  afterEach(() => {
    fs.rmSync(directory, { recursive: true, force: true });
  });

  test("DATABASE_PASSWORD reaches psql in PGPASSWORD from standard input, never as an argument; it connects as the app does", () => {
    directory = standIns({
      psql: [
        `printf '%s\\n' "$@" > "${"$"}{0%/*}/arguments"`,
        `printf '%s' "$PGPASSWORD" > "${"$"}{0%/*}/password"`,
        `printf '%s' "$PGCONNECT_TIMEOUT" > "${"$"}{0%/*}/timeout"`,
        "echo 1",
      ].join("\n"),
    });

    const result = runCheck(
      POSTGRES_CHECK_SCRIPT,
      ["oneuptime-doctor", "postgres", "5432", "postgres", "oneuptimedb"],
      { directory: directory, input: `${PASSWORD}\n` },
    );

    expect(result.status).toBe(0);
    expect(result.stdout.trim()).toBe(`${POSTGRES_MARK}accepted`);
    expect(fs.readFileSync(path.join(directory, "password"), "utf8")).toBe(
      PASSWORD,
    );
    expect(fs.readFileSync(path.join(directory, "timeout"), "utf8")).toBe("5");

    const args = fs
      .readFileSync(path.join(directory, "arguments"), "utf8")
      .trim()
      .split("\n");

    expect(args).toEqual([
      "-X",
      "-w",
      "-q",
      "-t",
      "-A",
      "-h",
      "postgres",
      "-p",
      "5432",
      "-U",
      "postgres",
      "-d",
      "oneuptimedb",
      "-c",
      "select 1",
    ]);
    expect(args.join(" ")).not.toContain("p4ss");
    expect(postgresAnswerOf(result)).toEqual({ outcome: "accepted" });
  });

  test("a refusal prints the mark, then what psql said", () => {
    directory = standIns({
      psql: [
        'echo \'psql: error: connection to server at "postgres" (172.18.0.2), port 5432 failed: FATAL:  password authentication failed for user "postgres"\' >&2',
        "exit 2",
      ].join("\n"),
    });

    const result = runCheck(
      POSTGRES_CHECK_SCRIPT,
      ["oneuptime-doctor", "postgres", "5432", "postgres", "oneuptimedb"],
      { directory: directory, input: "wrong\n" },
    );

    expect(result.status).toBe(0);
    expect(postgresAnswerOf(result)).toEqual({
      outcome: "refused",
      reason: "password",
      said: 'connection to server at "postgres" (172.18.0.2), port 5432 failed: FATAL: password authentication failed for user "postgres"',
    });
  });
});

describe("what PostgreSQL said, told apart", () => {
  const refused = (lines) => {
    return postgresAnswerOf(
      ok([`${POSTGRES_MARK}refused`].concat(lines).join("\n")),
    );
  };

  test.each([
    [
      'psql: error: connection to server at "postgres" (172.18.0.2), port 5432 failed: FATAL:  password authentication failed for user "postgres"',
      "password",
    ],
    [
      'psql: error: connection to server at "postgres" (172.18.0.2), port 5432 failed: fe_sendauth: no password supplied',
      "no-password",
    ],
    [
      'psql: error: connection to server at "postgres" (172.18.0.2), port 5432 failed: FATAL:  sorry, too many clients already',
      "too-many-clients",
    ],
    [
      'psql: error: connection to server at "postgres" (172.18.0.2), port 5432 failed: FATAL:  remaining connection slots are reserved for non-replication superuser connections',
      "too-many-clients",
    ],
    [
      'psql: error: connection to server at "postgres" (172.18.0.2), port 5432 failed: FATAL:  database "oneuptime" does not exist',
      "no-database",
    ],
    [
      'psql: error: connection to server at "postgres" (172.18.0.2), port 5432 failed: FATAL:  role "oneuptime" does not exist',
      "no-user",
    ],
    [
      'psql: error: connection to server at "postgres" (172.18.0.2), port 5432 failed: FATAL:  the database system is starting up',
      "starting",
    ],
    [
      'psql: error: connection to server at "postgres" (172.18.0.2), port 5432 failed: FATAL:  the database system is shutting down',
      "shutting-down",
    ],
    [
      'psql: error: could not translate host name "db.internal" to address: Name or service not known',
      "unresolved",
    ],
    [
      'psql: error: connection to server at "10.0.0.5", port 5432 failed: timeout expired',
      "timeout",
    ],
    [
      'psql: error: connection to server at "postgres" (172.18.0.2), port 5433 failed: Connection refused\n\tIs the server running on that host and accepting TCP/IP connections?',
      "not-listening",
    ],
    [
      'psql: error: connection to server at "postgres" (172.18.0.2), port 5432 failed: FATAL:  no pg_hba.conf entry for host "172.18.0.2"',
      "other",
    ],
  ])("%s -> %s", (said, reason) => {
    expect(refused(said.split("\n")).reason).toBe(reason);
  });

  test("the line shown is the one that says it, without psql's prefix", () => {
    expect(
      refused([
        'psql: error: connection to server at "postgres" (172.18.0.2), port 5433 failed: Connection refused',
        "\tIs the server running on that host and accepting TCP/IP connections?",
      ]).said,
    ).toBe(
      'connection to server at "postgres" (172.18.0.2), port 5433 failed: Connection refused',
    );
  });

  test("no mark: the check did not run, and why, in Docker's words", () => {
    expect(
      postgresAnswerOf({
        status: 1,
        stdout: "",
        stderr: 'service "postgres" is not running\n',
      }),
    ).toEqual({
      outcome: "unchecked",
      why: 'service "postgres" is not running',
    });
    expect(
      postgresAnswerOf({
        error: Object.assign(new Error("spawnSync docker ETIMEDOUT"), {
          code: "ETIMEDOUT",
        }),
      }),
    ).toEqual({ outcome: "unchecked", why: "it did not finish in time" });
  });
});

describe("what the doctor says of PostgreSQL", () => {
  const BUNDLED = settingsOf([`DATABASE_PASSWORD=${"c".repeat(64)}`]);
  const EXTERNAL = settingsOf([
    "DATABASE_HOST=db.internal",
    "DATABASE_PORT=6432",
    "DATABASE_USERNAME=oneuptime",
    "DATABASE_NAME=oneuptime",
    `DATABASE_PASSWORD=${"c".repeat(64)}`,
  ]);

  test("config.env's connection, with the defaults Compose ships", () => {
    expect(databaseOf(settingsOf([]))).toEqual({
      host: "postgres",
      port: "5432",
      user: "postgres",
      name: "oneuptimedb",
      password: "",
    });
    expect(databaseOf(EXTERNAL)).toEqual({
      host: "db.internal",
      port: "6432",
      user: "oneuptime",
      name: "oneuptime",
      password: "c".repeat(64),
    });
  });

  test("accepted: a note, so it is said either way", () => {
    expect(postgresFindings({ outcome: "accepted" }, BUNDLED, finding)).toEqual(
      [
        finding(
          "postgres-password-accepted",
          "note",
          "PostgreSQL accepts the DATABASE_PASSWORD in config.env, so the app can sign in to its database.",
        ),
      ],
    );
    expect(
      postgresFindings({ outcome: "accepted" }, EXTERNAL, finding)[0].message,
    ).toBe(
      "The PostgreSQL at db.internal:6432 accepts the DATABASE_PASSWORD in config.env, so the app can sign in to its database.",
    );
  });

  test("a refused password: something to fix, the way to change it for the bundled one, and what PostgreSQL said", () => {
    const said =
      'connection to server at "postgres" (172.18.0.2), port 5432 failed: FATAL: password authentication failed for user "postgres"';

    expect(
      postgresFindings(
        { outcome: "refused", reason: "password", said: said },
        BUNDLED,
        finding,
      ),
    ).toEqual([
      finding(
        "postgres-password-refused",
        "fix",
        "PostgreSQL refuses the DATABASE_PASSWORD in config.env, so OneUptime cannot use its database.",
        `PostgreSQL keeps the password it was created with: put that one back in DATABASE_PASSWORD, or change it in PostgreSQL and in config.env together, as ${CHANGE_PASSWORD_DOCS_URL} shows. Then run npm start.`,
        [said],
      ),
    ]);
    expect(
      postgresFindings(
        { outcome: "refused", reason: "password", said: said },
        EXTERNAL,
        finding,
      )[0].fix,
    ).toBe(
      "Set DATABASE_PASSWORD in config.env to the password of oneuptime on db.internal, then run npm start.",
    );
  });

  // Each with its own id, for --json (#12821).
  test.each([
    [
      "no-password",
      "fix",
      "DATABASE_PASSWORD in config.env is empty",
      "postgres-password-empty",
    ],
    [
      "too-many-clients",
      "fix",
      "already has as many as it allows",
      "postgres-too-many-connections",
    ],
    [
      "no-database",
      "fix",
      "has no database oneuptimedb, the DATABASE_NAME",
      "postgres-database-missing",
    ],
    [
      "no-user",
      "fix",
      "has no user postgres, the DATABASE_USERNAME",
      "postgres-user-missing",
    ],
    ["starting", "warn", "is still starting", "postgres-starting"],
    ["shutting-down", "warn", "is shutting down", "postgres-shutting-down"],
    [
      "unresolved",
      "fix",
      "DATABASE_HOST in config.env, postgres, is a name",
      "postgres-host-unresolved",
    ],
    [
      "timeout",
      "fix",
      "does not answer within 5 seconds",
      "postgres-not-answering",
    ],
    [
      "not-listening",
      "fix",
      "Nothing takes connections at postgres:5432",
      "postgres-not-listening",
    ],
    [
      "other",
      "warn",
      "could not tell whether PostgreSQL accepts",
      "postgres-refused",
    ],
  ])("%s: %s, saying it", (reason, level, words, id) => {
    const said = postgresFindings(
      { outcome: "refused", reason: reason, said: "what psql said" },
      BUNDLED,
      finding,
    );

    expect(said).toHaveLength(1);
    expect(said[0].id).toBe(id);
    expect(said[0].level).toBe(level);
    expect(said[0].message).toContain(words);
    expect(said[0].fix).toBeTruthy();
    expect(said[0].details).toEqual(["what psql said"]);
  });

  test("too many clients: POSTGRES_MAX_CONNECTIONS for the bundled one, max_connections for another", () => {
    const refusal = {
      outcome: "refused",
      reason: "too-many-clients",
      said: "",
    };

    expect(postgresFindings(refusal, BUNDLED, finding)[0].fix).toContain(
      "POSTGRES_MAX_CONNECTIONS",
    );
    expect(postgresFindings(refusal, EXTERNAL, finding)[0].fix).toBe(
      "Close the connections something else holds on db.internal, or raise its max_connections.",
    );
  });

  test("the bundled PostgreSQL asked on another port: set it back to 5432", () => {
    expect(
      postgresFindings(
        { outcome: "refused", reason: "not-listening", said: "" },
        settingsOf(["DATABASE_PORT=5433"]),
        finding,
      )[0].fix,
    ).toBe(
      "The bundled PostgreSQL listens on port 5432: set DATABASE_PORT in config.env to 5432, then run npm start.",
    );
  });

  test("a check that could not run says so, and never that all is well", () => {
    expect(
      postgresFindings(
        { outcome: "unchecked", why: "it did not finish in time" },
        BUNDLED,
        finding,
      ),
    ).toEqual([
      finding(
        "postgres-password-unchecked",
        "note",
        "The doctor could not check whether PostgreSQL accepts the DATABASE_PASSWORD in config.env: it did not finish in time.",
      ),
    ]);
  });
});

describe("the Valkey check, run by sh in the valkey container", () => {
  let directory;

  afterEach(() => {
    fs.rmSync(directory, { recursive: true, force: true });
  });

  const INFO = [
    "# Memory",
    "used_memory:2080374784",
    "used_memory_human:1.94G",
    "maxmemory:2147483648",
    "maxmemory_human:2.00G",
    "maxmemory_policy:noeviction",
  ].join("\r\n");

  test("it signs in with the password its container runs with, in REDISCLI_AUTH, never as an argument", () => {
    directory = standIns({
      "valkey-cli": [
        `printf '%s\\n' "$@" > "${"$"}{0%/*}/arguments"`,
        `printf '%s' "$REDISCLI_AUTH" > "${"$"}{0%/*}/auth"`,
        `printf '%s\\r\\n' ${INFO.split("\r\n")
          .map((line) => {
            return `'${line}'`;
          })
          .join(" ")}`,
      ].join("\n"),
    });

    const result = runCheck(VALKEY_CHECK_SCRIPT, [], {
      directory: directory,
      env: { VALKEY_PASSWORD: "valkey-password" },
    });

    expect(result.status).toBe(0);
    expect(fs.readFileSync(path.join(directory, "auth"), "utf8")).toBe(
      "valkey-password",
    );
    expect(
      fs.readFileSync(path.join(directory, "arguments"), "utf8").trim(),
    ).toBe(["-h", "127.0.0.1", "INFO", "memory"].join("\n"));
    expect(valkeyAnswerOf(result)).toEqual({
      outcome: "answered",
      used: 2080374784,
      max: 2147483648,
      usedText: "1.94G",
      maxText: "2.00G",
    });
  });

  test("a Valkey that does not answer: the mark, then what valkey-cli said", () => {
    directory = standIns({
      "valkey-cli": [
        'echo "Could not connect to Valkey at 127.0.0.1:6379: Connection refused" >&2',
        "exit 1",
      ].join("\n"),
    });

    const result = runCheck(VALKEY_CHECK_SCRIPT, [], { directory: directory });

    expect(valkeyAnswerOf(result)).toEqual({
      outcome: "failed",
      said: "Could not connect to Valkey at 127.0.0.1:6379: Connection refused",
    });
  });

  test("full - at 95% of its maxmemory - is something to fix: it refuses writes", () => {
    const full = valkeyFindings(
      {
        outcome: "answered",
        used: 2080374784,
        max: 2147483648,
        usedText: "1.94G",
        maxText: "2.00G",
      },
      finding,
    );

    expect(full).toEqual([
      finding(
        "valkey-memory",
        "fix",
        "Valkey is full: it holds 1.94G of the 2.00G it may use (VALKEY_MAX_MEMORY), so OneUptime refuses telemetry, and nobody can sign in once the rest is used.",
        "If the server has memory to spare, raise VALKEY_MAX_MEMORY in config.env, then run npm start.",
      ),
    ]);
  });

  test("room to spare, or no limit: it answers, which passes", () => {
    expect(
      valkeyFindings(
        {
          outcome: "answered",
          used: 1000000,
          max: 2147483648,
          usedText: "976.56K",
          maxText: "2.00G",
        },
        finding,
      ),
    ).toEqual([
      finding(
        "valkey-ok",
        "ok",
        "Valkey answers, and holds 976.56K of the 2.00G it may use.",
      ),
    ]);
    expect(
      valkeyFindings(
        {
          outcome: "answered",
          used: 1000000,
          max: 0,
          usedText: "976.56K",
          maxText: "0B",
        },
        finding,
      )[0].message,
    ).toBe("Valkey answers, and holds 976.56K.");
  });

  test("not answering is something to fix; a check that could not run, a note", () => {
    expect(
      valkeyFindings({ outcome: "failed", said: "refused" }, finding)[0],
    ).toEqual(
      finding(
        "valkey",
        "fix",
        "Valkey does not answer inside its container, so nobody can sign in, and open pages no longer update by themselves.",
        "Read its log with npm run logs -- valkey.",
        ["refused"],
      ),
    );
    expect(
      valkeyFindings({ outcome: "unchecked", why: "it did not run" }, finding),
    ).toEqual([
      finding(
        "valkey-unchecked",
        "note",
        "The doctor could not check Valkey from inside its container: it did not run.",
      ),
    ]);
  });
});

describe("the ClickHouse check, run by sh in the clickhouse container", () => {
  let directory;

  afterEach(() => {
    fs.rmSync(directory, { recursive: true, force: true });
  });

  test("its health check's own request: Ok. is an answer", () => {
    directory = standIns({
      wget: [`printf '%s\\n' "$@" > "${"$"}{0%/*}/arguments"`, "echo Ok."].join(
        "\n",
      ),
    });

    const result = runCheck(CLICKHOUSE_CHECK_SCRIPT, [], {
      directory: directory,
    });

    expect(
      fs.readFileSync(path.join(directory, "arguments"), "utf8").trim(),
    ).toBe(["-q", "-O", "-", "http://127.0.0.1:8123/ping"].join("\n"));
    expect(clickhouseAnswerOf(result)).toEqual({ outcome: "answered" });
    expect(clickhouseFindings({ outcome: "answered" }, finding)).toEqual([
      finding("clickhouse-ok", "ok", "ClickHouse answers."),
    ]);
  });

  test("no answer is something to fix, with what wget said", () => {
    directory = standIns({
      wget: [
        'echo "wget: can\'t connect to remote host (127.0.0.1): Connection refused" >&2',
        "exit 4",
      ].join("\n"),
    });

    const answer = clickhouseAnswerOf(
      runCheck(CLICKHOUSE_CHECK_SCRIPT, [], { directory: directory }),
    );

    expect(answer).toEqual({
      outcome: "failed",
      said: "wget: can't connect to remote host (127.0.0.1): Connection refused",
    });
    expect(clickhouseFindings(answer, finding)[0].level).toBe("fix");
    expect(
      clickhouseFindings(
        { outcome: "unchecked", why: "it did not run" },
        finding,
      )[0].level,
    ).toBe("note");
  });
});

describe("which datastores are checked", () => {
  const SETTINGS = settingsOf([`DATABASE_PASSWORD=${"c".repeat(64)}`]);
  const SERVICES = ["postgres", "valkey", "clickhouse", "app", "ingress"];

  const recorder = () => {
    const calls = [];

    return {
      calls: calls,
      runCommand: (command, args, options) => {
        calls.push({ args: args, options: options });

        if (args[3] === "postgres") {
          return ok(`${POSTGRES_MARK}accepted\n`);
        }

        if (args[3] === "valkey") {
          return ok(
            `${VALKEY_MARK}answered\nused_memory:1000\nused_memory_human:1000B\nmaxmemory:0\n`,
          );
        }

        return ok(`${CLICKHOUSE_MARK}answered\nOk.\n`);
      },
    };
  };

  test("each that runs and passes its health check, from its own container, in turn", () => {
    const docker = recorder();
    const findings = datastoreFindings(
      docker.runCommand,
      SETTINGS,
      SERVICES,
      ["postgres", "valkey", "clickhouse"],
      finding,
    );

    expect(
      docker.calls.map((call) => {
        return call.args.slice(0, 4).join(" ");
      }),
    ).toEqual([
      "compose exec -T postgres",
      "compose exec -T valkey",
      "compose exec -T clickhouse",
    ]);
    // The password on standard input, and on no command line.
    expect(docker.calls[0].options).toEqual({
      input: `${"c".repeat(64)}\n`,
    });
    for (const call of docker.calls) {
      expect(call.args.join(" ")).not.toContain("c".repeat(64));
    }
    expect(
      findings.map((entry) => {
        return entry.level;
      }),
    ).toEqual(["note", "ok", "ok"]);
  });

  test("one that does not run, or fails its health check, is left to the services check", () => {
    const docker = recorder();

    expect(
      datastoreFindings(docker.runCommand, SETTINGS, SERVICES, [], finding),
    ).toEqual([]);
    expect(docker.calls).toEqual([]);
  });

  test("an install with no postgres service: it says it could not check", () => {
    const docker = recorder();

    expect(
      datastoreFindings(
        docker.runCommand,
        SETTINGS,
        ["app", "ingress"],
        [],
        finding,
      ),
    ).toEqual([
      finding(
        "postgres-password-unchecked",
        "note",
        "The doctor could not check whether PostgreSQL accepts the DATABASE_PASSWORD in config.env: this install runs no postgres container to check it from.",
      ),
    ]);
  });
});

/*
 * The free disk where each datastore keeps its data, read with df inside
 * its container (#12825): the disk its volume is on, wherever that is - on
 * Docker Desktop, inside its virtual machine, whose disk this computer
 * cannot read.
 */
describe("the disk each datastore's volume is on", () => {
  const GB = 1000 * 1000 * 1000;
  const disk = (filesystem, totalBytes, freeBytes) => {
    return {
      filesystem: filesystem,
      totalBytes: totalBytes,
      freeBytes: freeBytes,
    };
  };
  const ROOT = disk("/dev/sda1", 500 * GB, 200 * GB);
  const findingsOf = (rootDisk, volumeDisks) => {
    return volumeDiskFindings(
      rootDisk,
      "/var/lib/docker",
      volumeDisks,
      MINIMUM_FREE_DISK_TO_RUN_BYTES,
      finding,
    );
  };

  test("df's POSIX answer, as GNU df and BusyBox's write it", () => {
    expect(
      diskOf(
        "Filesystem     1024-blocks     Used Available Capacity Mounted on\n/dev/sda1        50620216 30108436  20495396      60% /var/lib/postgresql/data\n",
      ),
    ).toEqual({
      filesystem: "/dev/sda1",
      totalBytes: 50620216 * 1024,
      freeBytes: 20495396 * 1024,
    });
    expect(
      diskOf(
        "Filesystem           1024-blocks    Used Available Capacity Mounted on\noverlay               61255492  4518832  53595300   8% /data",
      ),
    ).toEqual({
      filesystem: "overlay",
      totalBytes: 61255492 * 1024,
      freeBytes: 53595300 * 1024,
    });
  });

  test("anything else is no disk", () => {
    for (const output of [
      "",
      "Filesystem 1024-blocks Used Available Capacity Mounted on",
      "df: /data: No such file or directory",
      "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 lots 0 some 1% /",
      "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 100",
    ]) {
      expect(diskOf(output)).toBe(null);
    }
  });

  test("df runs inside each datastore that runs, on the target of its volume", () => {
    const calls = [];
    const disks = volumeDisksOf(
      (command, args) => {
        calls.push([command].concat(args).join(" "));

        return args[3] === "clickhouse"
          ? { status: 1, stdout: "", stderr: "df: not found" }
          : ok(
              "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 100 50 40 50% /x",
            );
      },
      ["app", "valkey", "clickhouse", "postgres"],
    );

    expect(calls).toEqual([
      "docker compose exec -T postgres df -Pk -- /var/lib/postgresql/data",
      "docker compose exec -T clickhouse df -Pk -- /var/lib/clickhouse",
      "docker compose exec -T valkey df -Pk -- /data",
    ]);
    expect(disks).toEqual([
      { service: "postgres", disk: disk("/dev/sda1", 102400, 40960) },
      { service: "clickhouse", disk: null },
      { service: "valkey", disk: disk("/dev/sda1", 102400, 40960) },
    ]);
    expect(
      volumeDisksOf(() => {
        throw new Error("nothing runs, so nothing is asked");
      }, ["app"]),
    ).toEqual([]);
  });

  test("the targets are those docker-compose.yml mounts each datastore's volume on", () => {
    const compose = require("js-yaml").load(
      fs.readFileSync(
        path.join(__dirname, "../../docker-compose.base.yml"),
        "utf8",
      ),
    );

    for (const service of Object.keys(DATA_DIRECTORIES)) {
      // Its named volume's target, not the configuration files it mounts.
      const targets = compose.services[service].volumes
        .map((volume) => {
          // ${POSTGRES_VOLUME:-postgres}: the volume an install without the setting uses (#12893).
          return String(volume)
            .replace(/\$\{[A-Z0-9_]+:?-([^}]*)\}/g, "$1")
            .split(":");
        })
        .filter((parts) => {
          return Object.keys(compose.volumes).indexOf(parts[0]) !== -1;
        })
        .map((parts) => {
          return parts[1].replace(/\/$/, "");
        });

      expect({ service, targets }).toEqual({
        service,
        targets: [DATA_DIRECTORIES[service]],
      });
    }
  });

  test("volumes on the disk at Docker's root are not said again: that disk is checked on its own", () => {
    expect(
      findingsOf(ROOT, [
        { service: "postgres", disk: ROOT },
        { service: "clickhouse", disk: ROOT },
      ]),
    ).toEqual([]);
    // The same disk under another name, as a container may see it.
    expect(
      findingsOf(ROOT, [
        {
          service: "postgres",
          disk: disk("/dev/root", 500 * GB, 200 * GB - 50 * 1000 * 1000),
        },
      ]),
    ).toEqual([]);
  });

  test("a volume on another disk is checked, the volumes on one disk together", () => {
    const other = disk("/dev/sdb1", 100 * GB, 1.5 * GB);

    expect(
      findingsOf(ROOT, [
        { service: "postgres", disk: other },
        { service: "clickhouse", disk: other },
        { service: "valkey", disk: ROOT },
      ]),
    ).toEqual([
      finding(
        { id: "disk-low", component: "postgres, clickhouse" },
        "fix",
        "The disk the postgres and clickhouse volumes are on is nearly full: 1500 MB free. The databases stop when it fills.",
        FREE_DISK_FIX,
      ),
    ]);
    expect(
      findingsOf(ROOT, [
        { service: "postgres", disk: disk("/dev/sdb1", 100 * GB, 60 * GB) },
      ]),
    ).toEqual([
      finding(
        { id: "disk-ok", component: "postgres" },
        "ok",
        "60 GB free on the disk the postgres volume is on.",
      ),
    ]);
  });

  test("with Docker's root unread, as on Docker Desktop, the volumes' disk is the one checked, with where Docker Desktop sets its size", () => {
    const vm = disk("/dev/vda1", 62 * GB, 1 * GB);

    expect(
      findingsOf(null, [
        { service: "postgres", disk: vm },
        { service: "clickhouse", disk: vm },
        { service: "valkey", disk: null },
      ]),
    ).toEqual([
      finding(
        { id: "disk-low", component: "postgres, clickhouse" },
        "fix",
        "The disk the postgres and clickhouse volumes are on is nearly full: 1000 MB free. The databases stop when it fills.",
        `${FREE_DISK_FIX} On Docker Desktop, Settings > Resources sets how much disk Docker may use.`,
      ),
    ]);
  });

  test("when no disk could be read, it says it could not check: never nothing", () => {
    for (const volumeDisks of [[], [{ service: "postgres", disk: null }]]) {
      expect(findingsOf(null, volumeDisks)).toEqual([
        finding(
          "disk-unchecked",
          "note",
          "Free disk could not be checked: Docker keeps its images and data at /var/lib/docker this computer cannot read, as Docker Desktop does inside its virtual machine, and no OneUptime database runs to read it from. On Docker Desktop, Settings > Resources shows how much disk Docker may use.",
        ),
      ]);
    }
  });

  test("the fix removes the images of earlier releases no container uses, of this install alone, and never a volume (#12845)", () => {
    expect(FREE_DISK_FIX).toContain(
      "npm run cleanup removes the images of earlier OneUptime releases that no container uses",
    );
    expect(ROOT_PACKAGE.scripts.cleanup).toBe(
      "node ./Scripts/Install/OldImages.js",
    );
    // Not the commands that act on every project on the server.
    expect(FREE_DISK_FIX).not.toContain("prune");
    expect(FREE_DISK_FIX).not.toContain("--volumes");
    expect(FREE_DISK_FIX).toContain("Never remove a volume");
  });
});
