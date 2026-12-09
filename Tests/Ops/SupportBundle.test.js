/*
 * `npm run doctor -- --bundle` (Scripts/Install/SupportBundle.js, #12797):
 * one archive to attach to a support request, written on the Docker Compose
 * host whether the app answers or not.
 *
 *   - Its scrub gives each line of the corpus both command-line bundles
 *     share (Common's SecretPatternsCorpus.json) as diagnose.sh's scrub_text
 *     gives it, from the patterns the app reads (SecretPatterns.json).
 *   - With the app's container stopped, the archive holds what the doctor
 *     said, docker compose ps, docker inspect, each service's log, config.env
 *     redacted and the versions; when the app answers, its support bundle and
 *     its checks too.
 *   - No value of a secret setting of config.env, nor what the file of a
 *     NAME_FILE setting holds, is anywhere in it: each file is read whole.
 *   - It is its owner's alone, and nothing is sent anywhere: the one request
 *     --bundle adds is the support bundle's, to the ingress on this server.
 *
 * The doctor runs as `npm run doctor -- --bundle` runs it, with Docker and
 * the network stood in for (as Tests/Ops/Doctor.test.js stands them in).
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const {
  DOCTOR_PATH,
  READY_PATH,
  run,
} = require("../../Scripts/Install/Doctor");
const {
  ARCHIVE_PREFIX,
  REDACTED,
  SUPPORT_BUNDLE_PATH,
  archiveNameOf,
  hiddenValuesOf,
  readSecretPatterns,
  redactedConfigOf,
  scrubberOf,
  secretNameTestOf,
  whyNoBundleOf,
} = require("../../Scripts/Install/SupportBundle");
const {
  readSettings,
} = require("../../Scripts/Install/ReplacePlaceholderSecrets");
const {
  LOCAL_INGRESS_PORT,
  PROXY_PROTOCOL_SETTING,
  readsProxyProtocol,
} = require("../../Scripts/Install/FollowIngressPort");
const { entriesOfTarGz } = require("./Utils/TarArchive");

const REPO_ROOT = path.resolve(__dirname, "../..");
const CORPUS = JSON.parse(
  fs.readFileSync(
    path.join(
      REPO_ROOT,
      "packages/Common/Tests/Server/Utils/SecretPatternsCorpus.json",
    ),
    "utf8",
  ),
);
const NOW = new Date("2026-12-04T10:00:00.000Z");
const SERVICES = ["postgres", "valkey", "clickhouse", "app", "ingress"];

// The secrets of config.env: each its own, so the archive can be searched for each.
const SECRETS = {
  ONEUPTIME_SECRET: "cluster-Key-0f1e2d3c4b5a69788796a5b4",
  ENCRYPTION_SECRET: "encryption-Secret-77aa66bb55cc44dd",
  DATABASE_PASSWORD: "database-Password-1a2b3c4d5e6f",
  CLICKHOUSE_PASSWORD: "clickhouse-Password-9z8y7x6w",
  VALKEY_PASSWORD: "valkey-Password-5v4u3t2s",
  REGISTER_PROBE_KEY: "register-Probe-Key-ab12cd34",
  GLOBAL_PROBE_1_KEY: "global-Probe-1-Key-ef56gh78",
  SLACK_APP_CLIENT_SECRET: "slack-Client-Secret-ij90kl12",
  SLACK_APP_SIGNING_SECRET: "slack-Signing-Secret-mn34op56",
  OPENAI_API_KEY: "sk-openai-Key-qr78st90uv",
  SMTP_PASSWORD: "smtp Password with spaces 42",
};

// What the file SMTP_PASSWORD_FILE names holds: read to be hidden, never written.
const FILE_HELD_SECRET = "file-Held-Smtp-Password-wx12yz34";

const CONFIG = [
  "# OneUptime's settings",
  "HOST=oneuptime.example.com",
  "HTTP_PROTOCOL=https",
  "PROVISION_SSL=false",
  "ONEUPTIME_HTTP_PORT=80",
  "APP_TAG=release",
  `ONEUPTIME_SECRET=${SECRETS.ONEUPTIME_SECRET}`,
  `ENCRYPTION_SECRET=${SECRETS.ENCRYPTION_SECRET}`,
  `DATABASE_PASSWORD=${SECRETS.DATABASE_PASSWORD}`,
  `CLICKHOUSE_PASSWORD="${SECRETS.CLICKHOUSE_PASSWORD}"`,
  `VALKEY_PASSWORD='${SECRETS.VALKEY_PASSWORD}'`,
  `REGISTER_PROBE_KEY=${SECRETS.REGISTER_PROBE_KEY}`,
  `GLOBAL_PROBE_1_KEY=${SECRETS.GLOBAL_PROBE_1_KEY}`,
  `SLACK_APP_CLIENT_SECRET=${SECRETS.SLACK_APP_CLIENT_SECRET}`,
  `# SLACK_APP_SIGNING_SECRET=${SECRETS.SLACK_APP_SIGNING_SECRET}`,
  `export OPENAI_API_KEY=${SECRETS.OPENAI_API_KEY}`,
  `SMTP_PASSWORD="${SECRETS.SMTP_PASSWORD}"`,
  "SMTP_PASSWORD_FILE=./secrets/smtp-password",
  "BILLING_ENABLED=false",
  "ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW=60",
  "",
].join("\n");

// The app's log as it stopped: it names the secrets it was given, as a log may.
const APP_LOG = [
  `2026-12-04T09:59:01.000Z app  | Connecting to postgres://postgres:${SECRETS.DATABASE_PASSWORD}@postgres:5432/oneuptimedb`,
  `2026-12-04T09:59:02.000Z app  | Starting with ENCRYPTION_SECRET=${SECRETS.ENCRYPTION_SECRET} and the key ${SECRETS.ONEUPTIME_SECRET}`,
  `2026-12-04T09:59:03.000Z app  | SMTP login with ${FILE_HELD_SECRET} failed: Authorization: Bearer abc.def.ghi`,
  `2026-12-04T09:59:04.000Z app  | {"valkeyPassword":"${SECRETS.VALKEY_PASSWORD}","probeKey":"${SECRETS.GLOBAL_PROBE_1_KEY}"}`,
  "2026-12-04T09:59:05.000Z app  | Error: connect ECONNREFUSED 172.18.0.2:5432; exiting",
  "",
].join("\n");

/*
 * What ClickHouse logged of two statements it ran (#13399): a user's
 * password and an S3 secret key that no setting names, so only the
 * patterns find them. And of the statements that hold the password of a
 * table function and of a database engine, an S3 session token and an
 * Azure storage account's key, as an argument and in a connection string
 * (#13408).
 */
const STATEMENT_SECRETS = {
  userPassword: "ch-User-Pa55word-13399",
  s3SecretKey: "wJalrXUtnFEMI/K7MDENG/bPxRfiCYEXAMPLEKEY",
  tableFunctionPassword: "mysql-Pa55word-13408",
  remotePassword: "remote-Pa55word-13408",
  databaseEnginePassword: "pg-Db-Pa55word-13408",
  s3SessionToken: "IQoJb3JpZ2luX2VjEJr/Session+Token=13408",
  azureAccountKey: "acct-Key-13408/AbCdEf+GhIj==",
  azureConnectionStringKey: "conn-Key-13408/AbCd+Ef==",
};
const CLICKHOUSE_LOG = [
  `2026-12-04T09:59:00.000Z clickhouse  | executeQuery: CREATE USER app IDENTIFIED WITH sha256_password BY '${STATEMENT_SECRETS.userPassword}'`,
  `2026-12-04T09:59:00.500Z clickhouse  | executeQuery: SELECT * FROM s3('https://bucket.s3.amazonaws.com/x.csv', 'AKIAIOSFODNN7EXAMPLE', '${STATEMENT_SECRETS.s3SecretKey}')`,
  `2026-12-04T09:59:00.600Z clickhouse  | executeQuery: SELECT * FROM mysql('db:3306', 'shop', 'orders', 'reader', '${STATEMENT_SECRETS.tableFunctionPassword}') JOIN remoteSecure('ch-2:9440', shop.t, 'reader', '${STATEMENT_SECRETS.remotePassword}', rand()) USING (id)`,
  `2026-12-04T09:59:00.700Z clickhouse  | executeQuery: CREATE DATABASE pg_db ENGINE = PostgreSQL('pg:5432', 'shop', 'reader', '${STATEMENT_SECRETS.databaseEnginePassword}', 'schema_name', 1)`,
  `2026-12-04T09:59:00.800Z clickhouse  | executeQuery: SELECT * FROM s3('https://bucket.s3.amazonaws.com/y.csv', 'AKIAIOSFODNN7EXAMPLE', '${STATEMENT_SECRETS.s3SecretKey}', '${STATEMENT_SECRETS.s3SessionToken}', 'CSV')`,
  `2026-12-04T09:59:00.900Z clickhouse  | executeQuery: SELECT * FROM azureBlobStorage('https://acct.blob.core.windows.net', 'c', 'x.csv', 'acct', '${STATEMENT_SECRETS.azureAccountKey}', 'CSV') UNION ALL SELECT * FROM azureBlobStorage('DefaultEndpointsProtocol=https;AccountName=acct;AccountKey=${STATEMENT_SECRETS.azureConnectionStringKey};EndpointSuffix=core.windows.net', 'c', 'x.csv')`,
  "",
].join("\n");

const running = (service) => {
  return {
    ID: `${service}-id-0123456789`,
    Name: `oneuptime-${service}-1`,
    Service: service,
    State: "running",
    Health: "",
    ExitCode: 0,
  };
};

/*
 * A fake `docker` (and git, and df) for the doctor and its bundle: the
 * install's services, the app's container stopped when `appStopped`, each
 * service's log. runCommand(command, args, options), each call recorded.
 */
const fakeDocker = (appStopped) => {
  const calls = [];
  const containers = SERVICES.map((service) => {
    return service === "app" && appStopped
      ? Object.assign(running(service), { State: "exited", ExitCode: 1 })
      : running(service);
  });
  const ok = (stdout) => {
    return { status: 0, stdout: stdout, stderr: "" };
  };
  const failed = (stderr) => {
    return { status: 1, stdout: "", stderr: stderr };
  };

  const runCommand = (command, givenArgs) => {
    const args = givenArgs.filter((arg, index) => {
      return (
        givenArgs[0] !== "compose" ||
        (arg !== "-f" && givenArgs[index - 1] !== "-f")
      );
    });

    calls.push([command].concat(args).join(" "));

    if (command === "git") {
      return ok("18.4.0\n");
    }

    if (command === "df") {
      return ok(
        "Filesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 500000000 100000000 400000000 20% /\n",
      );
    }

    if (command !== "docker") {
      return failed(`unexpected ${command}`);
    }

    if (args[0] === "info") {
      return ok("29.0.1|16000000000|/var/lib/docker");
    }

    if (args[0] === "version") {
      return ok("Client: Docker Engine 29.0.1\nServer: Docker Engine 29.0.1\n");
    }

    if (args[0] === "system" && args[1] === "df") {
      return ok("TYPE TOTAL ACTIVE SIZE RECLAIMABLE\nImages 5 5 4.2GB 0B\n");
    }

    if (args[0] === "compose" && args[1] === "version") {
      return ok("2.29.7");
    }

    if (args[0] === "compose" && args[1] === "images") {
      return ok(
        "CONTAINER REPOSITORY TAG IMAGE ID SIZE\noneuptime-app-1 oneuptime/app release 0123456789ab 1.2GB\n",
      );
    }

    if (args[0] === "compose" && args[1] === "config") {
      return args.indexOf("--format") !== -1
        ? ok(JSON.stringify({ services: {} }))
        : ok(`${SERVICES.join("\n")}\n`);
    }

    if (args[0] === "compose" && args[1] === "ps") {
      if (args.indexOf("--format") !== -1) {
        return ok(
          containers
            .map((container) => {
              return JSON.stringify(container);
            })
            .join("\n"),
        );
      }

      if (args.indexOf("--quiet") !== -1) {
        return ok(
          `${containers
            .map((container) => {
              return container.ID;
            })
            .join("\n")}\n`,
        );
      }

      return ok(
        `NAME SERVICE STATUS\n${containers
          .map((container) => {
            return `${container.Name} ${container.Service} ${container.State}`;
          })
          .join("\n")}\n`,
      );
    }

    if (args[0] === "inspect") {
      if (args[2] === "{{.State.OOMKilled}}") {
        return ok("false\n");
      }

      return ok(
        `${containers
          .map((container) => {
            return `/${container.Name} state=${container.State} health=none exit-code=${container.ExitCode} oom-killed=false restarts=0 image=oneuptime/${container.Service}:release`;
          })
          .join("\n")}\n`,
      );
    }

    if (args[0] === "compose" && args[1] === "logs") {
      const service = args[args.length - 1];

      if (service === "clickhouse") {
        return ok(CLICKHOUSE_LOG);
      }

      return ok(
        service === "app"
          ? APP_LOG
          : `2026-12-04T09:59:00.000Z ${service}  | ready\n`,
      );
    }

    if (args[0] === "compose" && args[1] === "exec") {
      return failed(`service "${args[3]}" is not running`);
    }

    if (args[0] === "ps" || args[0] === "image") {
      return ok("");
    }

    return failed(`unexpected docker ${args.join(" ")}`);
  };

  return { runCommand: runCommand, calls: calls };
};

/*
 * A fake network: the ingress on this server answers its ready check, the
 * doctor's POST and the support bundle's as the app does when `appAnswers`,
 * and 502 when not; every request is recorded. With `proxyProtocol`
 * (INGRESS_PROXY_PROTOCOL=true, #12980), the port ONEUPTIME_HTTP_PORT
 * publishes takes only connections that open with the PROXY protocol, which
 * nothing on this server sends: nginx closes each request made there, as it
 * does on a broken PROXY header, and answers this server's own at
 * 127.0.0.1:7848.
 */
const fakeNetwork = (appAnswers, bundle, proxyProtocol) => {
  const requests = [];

  const request = (url, options) => {
    const method = (options && options.method) || "GET";

    requests.push({ url: url, method: method });

    const json = (answer) => {
      return Promise.resolve({
        status: 200,
        body: JSON.stringify(answer),
        json: answer,
      });
    };

    if (proxyProtocol && url.startsWith("http://localhost")) {
      return Promise.resolve({ error: "socket hang up" });
    }

    if (!appAnswers) {
      return Promise.resolve({ status: 502, body: "Bad Gateway" });
    }

    if (url.endsWith(READY_PATH)) {
      return Promise.resolve({ status: 200, body: "" });
    }

    if (url.endsWith(DOCTOR_PATH) && method === "POST") {
      return json(bundle.doctor);
    }

    if (url.endsWith(SUPPORT_BUNDLE_PATH) && method === "POST") {
      return json(bundle);
    }

    return Promise.resolve({ error: "ECONNREFUSED" });
  };

  return { request: request, requests: requests };
};

// The app's answers: its checks, and a support bundle that quotes what it was given.
const BUNDLE = {
  version: { current: "18.4.0" },
  doctor: {
    findings: [
      {
        id: "setup-email",
        level: "fix",
        title: "Email",
        sentence: "Not set up yet: OneUptime cannot send invitations.",
        fixSentence: "Finish it on the Server Setup page.",
      },
    ],
    checked: ["postgres", "clickhouse", "valkey"],
    version: { current: "18.4.0" },
    addressProof: "0123abcd.signature",
    checkedAt: NOW.toISOString(),
  },
  failedJobs: [
    {
      name: "SendEmail",
      error: `connect smtp://mailer:${SECRETS.SMTP_PASSWORD}@smtp.example.com failed with ${SECRETS.DATABASE_PASSWORD}`,
    },
  ],
  config: { HOST: "oneuptime.example.com", BILLING_ENABLED: "false" },
};

/*
 * Runs `npm run doctor` with these arguments where config.env (CONFIG, or
 * `config`) is, beside the file SMTP_PASSWORD_FILE names: { code, output,
 * archives (each { file, name, mode, entries }), requests, calls }.
 */
const runDoctor = async (options) => {
  const given = options || {};
  const config = given.config || CONFIG;
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "support-bundle-"));
  const docker = fakeDocker(given.appStopped);
  const network = fakeNetwork(
    !given.appStopped,
    BUNDLE,
    readsProxyProtocol(readSettings(config).get(PROXY_PROTOCOL_SETTING)),
  );
  const lines = [];

  try {
    fs.writeFileSync(path.join(directory, "config.env"), config);
    fs.mkdirSync(path.join(directory, "secrets"));
    fs.writeFileSync(
      path.join(directory, "secrets", "smtp-password"),
      `${FILE_HELD_SECRET}\n`,
    );

    const code = await run({
      cwd: directory,
      env: {},
      argv: given.argv,
      log: (line) => {
        lines.push(line);
      },
      runCommand: docker.runCommand,
      request: network.request,
      certificate: () => {
        return Promise.resolve({
          authorized: true,
          authorizationError: null,
          subject: "oneuptime.example.com",
          issuer: "Let's Encrypt",
          validTo: "Feb 10 10:00:00 2027 GMT",
          altNames: "DNS:oneuptime.example.com",
        });
      },
      interfaces: {},
      now: NOW,
      ask: () => {
        return Promise.resolve(null);
      },
    });

    const archives = fs
      .readdirSync(directory)
      .filter((name) => {
        return name.endsWith(".tar.gz");
      })
      .map((name) => {
        const file = path.join(directory, name);
        const listed = spawnSync("tar", ["-tzf", file], { encoding: "utf8" });

        return {
          name: name,
          mode: fs.statSync(file).mode & 0o777,
          entries: entriesOfTarGz(fs.readFileSync(file)),
          // What this machine's tar lists of it, when it has one.
          listed: listed.error ? null : listed.stdout,
        };
      });

    return {
      code: code,
      output: lines.join("\n"),
      archives: archives,
      requests: network.requests,
      calls: docker.calls,
    };
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
};

// An entry of the archive by its path in the archive's folder.
const entryOf = (archive, name) => {
  return archive.entries.find((entry) => {
    return entry.path === `${archive.name.replace(/\.tar\.gz$/, "")}/${name}`;
  });
};

const pathsOf = (archive) => {
  const folder = `${archive.name.replace(/\.tar\.gz$/, "")}/`;

  return archive.entries.map((entry) => {
    return entry.path.startsWith(folder)
      ? entry.path.slice(folder.length)
      : entry.path;
  });
};

// Every secret of config.env, the file-held one and ClickHouse's statements', each in each form a file could write it.
const SECRET_VALUES = Object.values(SECRETS).concat(
  [FILE_HELD_SECRET],
  Object.values(STATEMENT_SECRETS),
);

const leaksOf = (archive) => {
  const leaks = [];

  for (const entry of archive.entries) {
    for (const value of SECRET_VALUES) {
      for (const form of [value, JSON.stringify(value).slice(1, -1)]) {
        if (entry.text.indexOf(form) !== -1) {
          leaks.push(`${entry.path}: ${value}`);
        }
      }
    }
  }

  return leaks;
};

/*
 * #13114: in the app's container, the key comes from the file
 * ONEUPTIME_SECRET_FILE names when it is set, as the app reads it (#12881):
 * a file it could not read, or a key in it the app refuses from every
 * caller, is said with the file.
 */
describe("the bundle asked inside the app's container, with the key in a file", () => {
  const INSIDE = "inside the app's container";

  test("why no bundle came names the key's file and why it could not be read", () => {
    expect(
      whyNoBundleOf(
        {
          skipped: true,
          keyFile: "/run/secrets/oneuptime_secret",
          keyFileError: "EACCES",
        },
        INSIDE,
      ),
    ).toBe(
      "the app's container could not read the key's file, /run/secrets/oneuptime_secret (ONEUPTIME_SECRET_FILE: EACCES), so it was not asked inside the app's container",
    );
    expect(
      whyNoBundleOf(
        { skipped: true, keyFile: "/run/secrets/oneuptime_secret" },
        INSIDE,
      ),
    ).toBe(
      "the key in /run/secrets/oneuptime_secret, which ONEUPTIME_SECRET_FILE names in the app's container, is one OneUptime refuses, so it was not asked inside the app's container",
    );
    // Without a file, as before.
    expect(whyNoBundleOf({ skipped: true }, INSIDE)).toBe(
      "the app's container runs with an ONEUPTIME_SECRET OneUptime refuses, so it was not asked inside the app's container",
    );
  });

  test("the script in the container reads the file, and asks nothing when it cannot", () => {
    const folder = fs.mkdtempSync(path.join(os.tmpdir(), "bundle-key-file-"));
    const missing = path.join(folder, "missing");

    try {
      const result = spawnSync(
        process.execPath,
        [
          "-e",
          fs.readFileSync(
            path.join(
              REPO_ROOT,
              "Scripts/Install/SupportBundleInAppContainer.js",
            ),
            "utf8",
          ),
        ],
        {
          encoding: "utf8",
          env: {
            PATH: process.env.PATH,
            // Nothing listens there: were it asked, the answer would be an error.
            PORT: "1",
            ONEUPTIME_SECRET: "a-key-the-app-does-not-read",
            ONEUPTIME_SECRET_FILE: missing,
          },
        },
      );

      expect(result.stdout.trim()).toBe(
        `oneuptime-doctor-answer:${JSON.stringify({
          keyFile: missing,
          skipped: true,
          keyFileError: "ENOENT",
        })}`,
      );
    } finally {
      fs.rmSync(folder, { recursive: true, force: true });
    }
  });
});

describe("the doctor's scrub, from the patterns the app reads", () => {
  const patterns = readSecretPatterns();

  test.each(CORPUS.lines.map((line) => [line.text, line]))(
    "%j: as diagnose.sh's scrub_text gives it, with no secret left",
    (_text, line) => {
      const scrubbed = scrubberOf(
        patterns,
        hiddenValuesOf(CORPUS.hidden),
      )(line.text);

      expect(scrubbed).toBe(line.scrubbed);

      for (const secret of line.secrets) {
        expect({ secret, left: scrubbed.includes(secret) }).toEqual({
          secret,
          left: false,
        });
      }
    },
  );

  test("a setting whose name says it holds a secret is one: ONEUPTIME_SECRET, DATABASE_PASSWORD, ENCRYPTION_SECRET, and every *_PASSWORD, *_KEY, *_SECRET or *_TOKEN of config.example.env", () => {
    const isSecretName = secretNameTestOf(patterns);
    const example = readSettings(
      fs.readFileSync(path.join(REPO_ROOT, "config.example.env"), "utf8"),
    );
    const named = [];

    example.forEach((_value, name) => {
      if (/_(PASSWORD|KEY|SECRET|TOKEN)$/.test(name)) {
        named.push(name);
      }
    });

    expect(named.length).toBeGreaterThan(5);

    for (const name of named.concat(Object.keys(SECRETS), [
      "ONEUPTIME_SECRET",
      "DATABASE_PASSWORD",
      "ENCRYPTION_SECRET",
      "SMTP_PASSWORD_FILE",
    ])) {
      expect({ name, secret: isSecretName(name) }).toEqual({
        name,
        secret: true,
      });
    }

    for (const name of [
      "HOST",
      "HTTP_PROTOCOL",
      "APP_TAG",
      "BILLING_ENABLED",
      "ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW",
      "DISABLE_MCP_OAUTH",
    ]) {
      expect({ name, secret: isSecretName(name) }).toEqual({
        name,
        secret: false,
      });
    }
  });

  test("config.env redacted: each secret's value, set or commented out; an empty one, the other settings and the comments as they are", () => {
    expect(
      redactedConfigOf(CONFIG, secretNameTestOf(patterns)).split("\n"),
    ).toEqual([
      "# OneUptime's settings",
      "HOST=oneuptime.example.com",
      "HTTP_PROTOCOL=https",
      "PROVISION_SSL=false",
      "ONEUPTIME_HTTP_PORT=80",
      "APP_TAG=release",
      `ONEUPTIME_SECRET=${REDACTED}`,
      `ENCRYPTION_SECRET=${REDACTED}`,
      `DATABASE_PASSWORD=${REDACTED}`,
      `CLICKHOUSE_PASSWORD=${REDACTED}`,
      `VALKEY_PASSWORD=${REDACTED}`,
      `REGISTER_PROBE_KEY=${REDACTED}`,
      `GLOBAL_PROBE_1_KEY=${REDACTED}`,
      `SLACK_APP_CLIENT_SECRET=${REDACTED}`,
      `# SLACK_APP_SIGNING_SECRET=${REDACTED}`,
      `export OPENAI_API_KEY=${REDACTED}`,
      `SMTP_PASSWORD=${REDACTED}`,
      `SMTP_PASSWORD_FILE=${REDACTED}`,
      "BILLING_ENABLED=false",
      "ON_CALL_CALENDAR_FEED_RATE_LIMIT_PER_TOKEN_PER_WINDOW=60",
      "",
    ]);
    expect(
      redactedConfigOf(
        "SMTP_PASSWORD=\nWEBHOOK_SECRET=''\nOPENAI_API_KEY=false\n",
        secretNameTestOf(patterns),
      ),
    ).toBe("SMTP_PASSWORD=\nWEBHOOK_SECRET=''\nOPENAI_API_KEY=false\n");
  });

  test("the archive is named for the host, without its port, and the time in UTC, as diagnose.sh names its own", () => {
    expect(archiveNameOf("OneUptime.Example.com:8443", NOW)).toBe(
      `${ARCHIVE_PREFIX}oneuptime.example.com-20261204T100000Z`,
    );
    expect(archiveNameOf("", NOW)).toBe(
      `${ARCHIVE_PREFIX}oneuptime-20261204T100000Z`,
    );
  });
});

describe("npm run doctor -- --bundle", () => {
  test("with the app's container stopped: ps, inspect, each service's log, config.env redacted and the versions, in one archive its owner's alone", async () => {
    const result = await runDoctor({ argv: ["--bundle"], appStopped: true });

    expect(result.archives.length).toBe(1);

    const archive = result.archives[0];

    expect(archive.name).toBe(
      "oneuptime-support-oneuptime.example.com-20261204T100000Z.tar.gz",
    );
    expect(archive.mode).toBe(0o600);
    expect(
      archive.entries.map((entry) => {
        return entry.mode;
      }),
    ).toEqual(
      archive.entries.map(() => {
        return 0o600;
      }),
    );
    expect(pathsOf(archive)).toEqual([
      "report.txt",
      "containers/ps.txt",
      "containers/inspect.txt",
      "containers/postgres.log",
      "containers/valkey.log",
      "containers/clickhouse.log",
      "containers/app.log",
      "containers/ingress.log",
      "config/config.env",
      "versions.txt",
    ]);

    // The archive tar itself reads, when this machine has one.
    if (archive.listed !== null) {
      expect(archive.listed.trim().split("\n")).toEqual(
        archive.entries.map((entry) => {
          return entry.path;
        }),
      );
    }

    expect(entryOf(archive, "containers/ps.txt").text).toContain(
      "oneuptime-app-1 app exited",
    );
    expect(entryOf(archive, "containers/inspect.txt").text).toContain(
      "/oneuptime-app-1 state=exited health=none exit-code=1",
    );
    expect(entryOf(archive, "containers/app.log").text).toContain(
      "Error: connect ECONNREFUSED 172.18.0.2:5432; exiting",
    );
    // A ClickHouse user's password and an S3 secret key, which only the patterns find (#13399).
    expect(entryOf(archive, "containers/clickhouse.log").text).toContain(
      [
        "executeQuery: CREATE USER app IDENTIFIED WITH sha256_password BY '***REDACTED***'",
        "2026-12-04T09:59:00.500Z clickhouse  | executeQuery: SELECT * FROM s3('https://bucket.s3.amazonaws.com/x.csv', '***REDACTED***', '***REDACTED***')",
        // A table function's and a database engine's password, an S3 session token and an Azure key; the host, database and table kept (#13408).
        "2026-12-04T09:59:00.600Z clickhouse  | executeQuery: SELECT * FROM mysql('db:3306', 'shop', 'orders', 'reader', '***REDACTED***') JOIN remoteSecure('ch-2:9440', shop.t, 'reader', '***REDACTED***', rand()) USING (id)",
        "2026-12-04T09:59:00.700Z clickhouse  | executeQuery: CREATE DATABASE pg_db ENGINE = PostgreSQL('pg:5432', 'shop', 'reader', '***REDACTED***', 'schema_name', 1)",
        "2026-12-04T09:59:00.800Z clickhouse  | executeQuery: SELECT * FROM s3('https://bucket.s3.amazonaws.com/y.csv', '***REDACTED***', '***REDACTED***', '***REDACTED***', 'CSV')",
        "2026-12-04T09:59:00.900Z clickhouse  | executeQuery: SELECT * FROM azureBlobStorage('https://acct.blob.core.windows.net', 'c', 'x.csv', 'acct', '***REDACTED***', 'CSV') UNION ALL SELECT * FROM azureBlobStorage('DefaultEndpointsProtocol=https;AccountName=acct;AccountKey=***REDACTED***;EndpointSuffix=core.windows.net', 'c', 'x.csv')",
      ].join("\n"),
    );
    expect(entryOf(archive, "versions.txt").text).toContain(
      "Server: Docker Engine 29.0.1",
    );
    expect(entryOf(archive, "config/config.env").text).toBe(
      redactedConfigOf(CONFIG, secretNameTestOf(readSecretPatterns())),
    );

    // What the doctor said, and why the app's answers are not in it.
    const report = entryOf(archive, "report.txt").text;

    expect(report).toContain("Checking this OneUptime:");
    expect(report).toContain(
      "Not in it: doctor.json, as OneUptime did not answer its checks.",
    );
    expect(report).toMatch(
      /Not in it: bundle\.json \(at http:\/\/localhost[^)]*: HTTP 502, and the app's container is not running\)\./,
    );
    expect(result.output).toContain("Support bundle: ");
    expect(result.output).toContain(
      "Nothing was sent anywhere: attach it to your support request yourself.",
    );
    expect(leaksOf(archive)).toEqual([]);
  });

  test("when the app answers: its support bundle and its checks too, each scrubbed and still JSON", async () => {
    const result = await runDoctor({ argv: ["--bundle"], appStopped: false });
    const archive = result.archives[0];

    expect(pathsOf(archive).slice(0, 3)).toEqual([
      "report.txt",
      "doctor.json",
      "bundle.json",
    ]);

    const bundle = JSON.parse(entryOf(archive, "bundle.json").text);
    const checks = JSON.parse(entryOf(archive, "doctor.json").text);

    expect(bundle.version).toEqual({ current: "18.4.0" });
    expect(bundle.config).toEqual(BUNDLE.config);
    expect(bundle.failedJobs[0].error).toBe(
      `connect smtp://mailer:***REDACTED***@smtp.example.com failed with ${REDACTED}`,
    );
    // Its checks, without the proof of this server's address, which is the doctor's alone.
    const expected = Object.assign({}, BUNDLE.doctor);
    delete expected.addressProof;
    expect(checks).toEqual(expected);
    expect(leaksOf(archive)).toEqual([]);
  });

  test("nothing is sent anywhere: the one request --bundle adds is the support bundle's, to the ingress on this server", async () => {
    const without = await runDoctor({ argv: [], appStopped: false });
    const withBundle = await runDoctor({
      argv: ["--bundle"],
      appStopped: false,
    });

    expect(without.archives).toEqual([]);

    const added = withBundle.requests.slice();

    for (const request of without.requests) {
      const at = added.findIndex((other) => {
        return other.url === request.url && other.method === request.method;
      });

      expect({ request, made: at !== -1 }).toEqual({ request, made: true });
      added.splice(at, 1);
    }

    expect(added).toEqual([
      { url: `http://localhost${SUPPORT_BUNDLE_PATH}`, method: "POST" },
    ]);
  });

  /*
   * Behind a load balancer that sends the PROXY protocol
   * (INGRESS_PROXY_PROTOCOL=true, #12980), the port ONEUPTIME_HTTP_PORT
   * publishes closes every connection that does not open with it. The
   * bundle is asked where the doctor asks its checks, at 127.0.0.1:7848,
   * the ingress's port for this server's own requests (#13115), never at
   * the published port: from there the archive got the app's bundle only
   * when its container ran and its answer fit the 24 MB read inside it.
   */
  test("with INGRESS_PROXY_PROTOCOL=true, the bundle is asked at 127.0.0.1:7848, as the doctor's checks are, and is in the archive", async () => {
    const result = await runDoctor({
      argv: ["--bundle"],
      appStopped: false,
      config: `${CONFIG}INGRESS_PROXY_PROTOCOL=true\n`,
    });

    expect(result.archives.length).toBe(1);
    expect(pathsOf(result.archives[0]).slice(0, 3)).toEqual([
      "report.txt",
      "doctor.json",
      "bundle.json",
    ]);
    expect(result.requests).toContainEqual({
      url: `http://127.0.0.1:${LOCAL_INGRESS_PORT}${SUPPORT_BUNDLE_PATH}`,
      method: "POST",
    });
    expect(
      result.requests.filter((request) => {
        return request.url.startsWith("http://localhost");
      }),
    ).toEqual([]);
    expect(leaksOf(result.archives[0])).toEqual([]);
  });

  /*
   * The archive holds the report the doctor prints, as report.txt, and
   * --json and --quiet print none: the pair is refused, as --fix is with
   * them (#12821), before anything is checked, asked or written - never an
   * archive without its report, or a --json run that silently writes none.
   */
  test.each([["--json"], ["--quiet"]])(
    "--bundle does not run with %s: it says why, checks nothing and writes no archive",
    async (flag) => {
      const result = await runDoctor({
        argv: ["--bundle", flag],
        appStopped: false,
      });
      const why = `--bundle puts the report it prints in the archive it writes, so it does not run with ${flag}.`;
      const instead =
        "Run npm run doctor -- --bundle on its own, and attach the archive it writes.";

      expect(result.code).toBe(2);
      expect(result.archives).toEqual([]);
      expect(result.calls).toEqual([]);
      expect(result.requests).toEqual([]);

      if (flag === "--json") {
        const report = JSON.parse(result.output);

        expect(report.exitCode).toBe(2);
        expect(report.findings).toEqual([
          expect.objectContaining({
            id: "doctor-option-invalid",
            level: "fix",
            title: why,
            fix: instead,
          }),
        ]);
      } else {
        expect(result.output).toContain(why);
        expect(result.output).toContain(instead);
      }
    },
  );
});
