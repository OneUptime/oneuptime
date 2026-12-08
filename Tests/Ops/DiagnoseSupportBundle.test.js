/*
 * `./diagnose.sh --bundle` (#12797): one archive to attach to a support
 * request, written from the operator's computer whether OneUptime answers
 * or not - the layout `npm run doctor -- --bundle` writes on Docker Compose.
 *
 *   - What it hides is SecretPatterns.json's, which the app and the doctor
 *     read: diagnose.sh, which runs alone, holds a copy, held here to the
 *     JSON, and its scrub gives each line of the corpus both command-line
 *     bundles share as the doctor's gives it, under every awk it may meet.
 *   - It collects the describe output, the events and the previous logs of
 *     the pods that are not ready, every container's log, the Helm values and
 *     the app's environment redacted, the versions, and OneUptime's own
 *     bundle and checks when the app answers.
 *   - No value of a secret it can read - the release's Secrets, the secret
 *     settings of the Helm values and of the app's environment - is anywhere
 *     in it, and nothing is sent anywhere.
 *   - The SQL text of running queries, which holds users' data, is left out
 *     unless --include-queries is given.
 *
 * It runs against the fake kubectl and helm of Tests/Ops/Utils/FakeKubectl,
 * with this machine's tools and with BusyBox's, and, where Ops Config Test
 * sets RUN_DIAGNOSE_OLD_BASH_TESTS=1, under bash 3.2 and 4.2.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");
const yaml = require("js-yaml");
const F = require("./Utils/FakeKubectl");
const {
  REDACTED,
  SHORTEST_HIDDEN_VALUE,
} = require("../../Scripts/Install/SupportBundle");

const REPO_ROOT = path.resolve(__dirname, "../..");
const PATTERNS = JSON.parse(
  fs.readFileSync(
    path.join(REPO_ROOT, "packages/Common/Server/Utils/SecretPatterns.json"),
    "utf8",
  ),
);
const CORPUS = JSON.parse(
  fs.readFileSync(
    path.join(
      REPO_ROOT,
      "packages/Common/Tests/Server/Utils/SecretPatternsCorpus.json",
    ),
    "utf8",
  ),
);
const DIAGNOSE_TEXT = fs.readFileSync(F.DIAGNOSE, "utf8");
const IMAGES = [
  "public.ecr.aws/docker/library/bash:3.2",
  "public.ecr.aws/docker/library/bash:4.2",
];
const RUN_IMAGES = process.env.RUN_DIAGNOSE_OLD_BASH_TESTS === "1";

const which = (tool) => {
  return spawnSync("bash", ["--norc", "-c", `command -v ${tool}`], {
    encoding: "utf8",
  }).stdout.trim();
};

const BUSYBOX = which("busybox");

// The release's secrets: each its own, so the archive can be searched for each.
const SECRETS = {
  oneuptimeSecret: "Zq8xK2mP9vL4nR7tW1yB6cD3fG5hJ0aS",
  encryptionSecret: "enc-Secret-Value-77aa",
  postgres: "pg-Pa55word-xyz9",
  clickhouse: "ch-Pa55word-abc7",
  valkey: "vk-Pa55word-def3",
  smtp: "smtp-Pa55word-q1",
  extraEnv: "extra-env-secret-42",
  plainEnv: "plain-env-Pa55-77",
};

/*
 * A ClickHouse user's password and an S3 secret key, in the statements
 * ClickHouse logged (#13399): no Secret or setting holds them, so only the
 * patterns find them. So do the password of a table function and of a
 * database engine, an S3 session token and an Azure storage account's key,
 * as an argument and in a connection string (#13408).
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

// What a value given in the Helm values or the Deployment holds, as the chart writes them.
const VALUES = [
  "host: oneuptime.example.com",
  `oneuptimeSecret: ${SECRETS.oneuptimeSecret}`,
  `encryptionSecret: "${SECRETS.encryptionSecret}"`,
  "postgresql:",
  "  auth:",
  "    username: postgres",
  `    password: ${SECRETS.postgres}`,
  "smtp:",
  "  host: smtp.example.com",
  `  password: ${SECRETS.smtp}`,
  "  enabled: true",
  "extraEnv:",
  "- name: LOG_LEVEL",
  "  value: debug",
  "- name: MY_API_TOKEN",
  `  value: ${SECRETS.extraEnv}`,
  "ssl:",
  "  certificate: |",
  "    -----BEGIN CERTIFICATE-----",
  "    MIIBszCCAVmgAwIBAgIUFakeFakeFake",
  "    -----END CERTIFICATE-----",
  "",
].join("\n");

const WORKER = "oneuptime-worker-6d9c7b8f5-6x9q";

/*
 * A log's lines as { time, text }, as the fake kubectl takes a log - its
 * text, or its lines, each its text or { time, text } - those without a
 * time logged at `time` (FakeKubectlBin's logEntriesOf logs them a minute
 * before each run asks, so two runs would not print the same times).
 */
const linesLoggedAt = (log, time) => {
  const lines = Array.isArray(log) ? log.slice() : log.split("\n");

  if (!Array.isArray(log) && lines[lines.length - 1] === "") {
    lines.pop();
  }

  return lines.map((line) => {
    return typeof line === "string"
      ? { time: time, text: line }
      : { time: line.time || time, text: line.text };
  });
};

/*
 * A release whose worker crash-loops, its last run's log naming the
 * secrets, and whose app answers with its bundle, which quotes one; the
 * Secrets hold the others. `patternsAlone`: the logs and the bundle name a
 * secret only where a setting names it or a pattern finds it, for a run
 * that reads neither the Secrets nor the Helm values. `bundleQuotes`: the
 * secret the bundle quotes, the Helm values' SMTP password unless given.
 * `loggedAt`: when each of its pods logged each line, which kubectl logs
 * --timestamps prints before it; a minute before, unless given.
 */
const releaseInTrouble = (options) => {
  const given = options || {};
  const loggedAt = given.loggedAt || F.ago(F.MINUTE);
  const cluster = F.healthyCluster();
  const app = F.podOf(cluster, "oneuptime-app-");
  const environment = [
    { name: "HOST", value: "oneuptime.example.com" },
    { name: "SMTP_PASSWORD", value: SECRETS.plainEnv },
    {
      name: "ONEUPTIME_SECRET",
      valueFrom: {
        secretKeyRef: { name: "oneuptime-secrets", key: "oneuptime-secret" },
      },
    },
  ];

  app.spec.containers[0].env = environment;
  cluster.secrets["oneuptime/oneuptime-secrets"] = {
    "oneuptime-secret": SECRETS.oneuptimeSecret,
    "encryption-secret": SECRETS.encryptionSecret,
  };
  cluster.secrets["oneuptime/oneuptime-postgresql"]["postgres-password"] =
    SECRETS.postgres;
  cluster.secrets["oneuptime/oneuptime-clickhouse"]["admin-password"] =
    SECRETS.clickhouse;
  cluster.secrets["oneuptime/oneuptime-valkey"]["valkey-password"] =
    SECRETS.valkey;
  cluster.deployments = [
    {
      apiVersion: "apps/v1",
      kind: "Deployment",
      metadata: {
        name: "oneuptime-app",
        namespace: "oneuptime",
        creationTimestamp: F.ago(F.DAY),
      },
      spec: {
        template: {
          spec: {
            containers: [{ name: "oneuptime-app", env: environment }],
          },
        },
      },
    },
  ];

  const worker = F.podOf(cluster, "oneuptime-worker-");

  worker.status.containerStatuses[0] = F.status("oneuptime-worker", {
    state: F.waiting(
      "CrashLoopBackOff",
      "back-off 5m0s restarting failed container",
    ),
    ready: false,
    restartCount: 7,
    lastState: F.terminated("Error", 1),
  });
  worker.status.conditions = worker.status.conditions.map((condition) => {
    return condition.type === "Ready" || condition.type === "ContainersReady"
      ? Object.assign({}, condition, { status: "False" })
      : condition;
  });
  cluster.logs[`${WORKER}/oneuptime-worker:previous`] = given.patternsAlone
    ? [
        `Error: connect postgres://postgres:${SECRETS.postgres}@oneuptime-postgresql:5432/oneuptimedb`,
        `VALKEY_PASSWORD=${SECRETS.valkey} refused`,
      ]
    : [
        `Error: connect postgres://postgres:${SECRETS.postgres}@oneuptime-postgresql:5432/oneuptimedb`,
        `key was ${SECRETS.oneuptimeSecret}`,
        "Authorization: Bearer abc.def.ghi",
      ];
  cluster.logs[`${WORKER}/oneuptime-worker`] = given.patternsAlone
    ? ["starting"]
    : [
        `starting with ENCRYPTION_SECRET=${SECRETS.encryptionSecret}`,
        `clickhouse said ${SECRETS.clickhouse}`,
      ];
  cluster.logs["oneuptime-clickhouse-0"] = [
    `executeQuery: CREATE USER app IDENTIFIED WITH sha256_password BY '${STATEMENT_SECRETS.userPassword}'`,
    `executeQuery: SELECT * FROM s3('https://bucket.s3.amazonaws.com/x.csv', 'AKIAIOSFODNN7EXAMPLE', '${STATEMENT_SECRETS.s3SecretKey}')`,
    `executeQuery: SELECT * FROM mysql('db:3306', 'shop', 'orders', 'reader', '${STATEMENT_SECRETS.tableFunctionPassword}') JOIN remoteSecure('ch-2:9440', shop.t, 'reader', '${STATEMENT_SECRETS.remotePassword}', rand()) USING (id)`,
    `executeQuery: CREATE DATABASE pg_db ENGINE = PostgreSQL('pg:5432', 'shop', 'reader', '${STATEMENT_SECRETS.databaseEnginePassword}', 'schema_name', 1)`,
    `executeQuery: SELECT * FROM s3('https://bucket.s3.amazonaws.com/y.csv', 'AKIAIOSFODNN7EXAMPLE', '${STATEMENT_SECRETS.s3SecretKey}', '${STATEMENT_SECRETS.s3SessionToken}', 'CSV')`,
    `executeQuery: SELECT * FROM azureBlobStorage('https://acct.blob.core.windows.net', 'c', 'x.csv', 'acct', '${STATEMENT_SECRETS.azureAccountKey}', 'CSV') UNION ALL SELECT * FROM azureBlobStorage('DefaultEndpointsProtocol=https;AccountName=acct;AccountKey=${STATEMENT_SECRETS.azureConnectionStringKey};EndpointSuffix=core.windows.net', 'c', 'x.csv')`,
  ];

  for (const key of Object.keys(cluster.logs)) {
    cluster.logs[key] = linesLoggedAt(cluster.logs[key], loggedAt);
  }

  cluster.events.push(
    F.event({
      name: WORKER,
      reason: "BackOff",
      message: "Back-off restarting failed container",
    }),
  );
  cluster.exec.unshift({
    pod: "^oneuptime-app-",
    command: "admin/health/support-bundle",
    stdout:
      given.appAnswer !== undefined
        ? given.appAnswer
        : `BUNDLE\n${JSON.stringify(
            {
              version: "18.4.0",
              note: given.patternsAlone
                ? "a b"
                : `a ${given.bundleQuotes || SECRETS.smtp} b`,
              doctor: { findings: [], checked: ["postgres"] },
            },
            null,
            2,
          )}\nDOCTOR\n${JSON.stringify(
            { findings: [], checked: ["postgres"] },
            null,
            2,
          )}\n`,
  });

  return cluster;
};

// An archive's entries by their paths in its folder.
const filesOf = (archive) => {
  const folder = `${archive.name.replace(/\.tar\.gz$/, "")}/`;
  const files = {};

  for (const entry of archive.entries) {
    if (entry.type === "file") {
      files[entry.path.slice(folder.length)] = entry.text;
    }
  }

  return files;
};

// Each secret found in a file of the archive, as it is or as JSON writes it.
const leaksOf = (archive) => {
  const leaks = [];

  for (const entry of archive.entries) {
    for (const value of Object.values(SECRETS).concat(
      Object.values(STATEMENT_SECRETS),
    )) {
      for (const form of [value, JSON.stringify(value).slice(1, -1)]) {
        if (entry.text.indexOf(form) !== -1) {
          leaks.push(`${entry.path}: ${value}`);
        }
      }
    }
  }

  return leaks;
};

// The files every run of a release in trouble writes, besides the Helm values.
const FILES_OF_A_RELEASE_IN_TROUBLE = [
  "bundle.json",
  "config/app-environment.txt",
  "containers/events.txt",
  "containers/get.txt",
  "containers/oneuptime-app-6d9c7b8f5-3x9q.oneuptime-app.log",
  "containers/oneuptime-app-6d9c7b8f5-3x9q.wait-for-postgres.log",
  "containers/oneuptime-clickhouse-0.clickhouse.log",
  "containers/oneuptime-nginx-6d9c7b8f5-5x9q.oneuptime-nginx.log",
  "containers/oneuptime-postgresql-0.oneuptime-postgresql.log",
  "containers/oneuptime-probe-1-6d9c7b8f5-7x9q.oneuptime-probe-1.log",
  "containers/oneuptime-valkey-0.oneuptime-valkey.log",
  `containers/${WORKER}.describe.txt`,
  `containers/${WORKER}.oneuptime-worker.log`,
  `containers/${WORKER}.oneuptime-worker.previous.log`,
  "doctor.json",
  "report.txt",
  "versions.txt",
];

describe("diagnose.sh's copy of what is secret", () => {
  const shellValue = (name) => {
    const assignment = new RegExp(`^${name}='([^']*)'$`, "m").exec(
      DIAGNOSE_TEXT,
    );

    return assignment ? assignment[1] : null;
  };

  test("its secret setting names, their exceptions and each rule's posix form are SecretPatterns.json's", () => {
    expect(shellValue("SECRET_SETTING_NAMES")).toBe(
      PATTERNS.secretSettingNames.pattern,
    );
    // Matched as grep -Ei and awk match on a name in upper case.
    expect(PATTERNS.secretSettingNames.flags).toBe("i");
    expect(shellValue("SECRET_SETTING_EXCEPTIONS")).toBe(
      PATTERNS.secretSettingNames.exceptions.join(" "),
    );

    const rules =
      /^secret_text_rules\(\) \{\n {2}cat <<'RULES'\n([\s\S]*?)\nRULES\n\}$/m.exec(
        DIAGNOSE_TEXT,
      );

    expect(rules).not.toBeNull();
    expect(rules[1].split("\n")).toEqual(
      PATTERNS.secretsInText.reduce((lines, rule) => {
        return lines.concat([
          rule.name,
          rule.posix.match,
          rule.posix.keep,
          rule.posix.separator,
          rule.posix.mask,
        ]);
      }, []),
    );

    // What the doctor's scrub hides, as diagnose.sh does.
    expect(
      Number(/^BUNDLE_SHORTEST_VALUE=(\d+)$/m.exec(DIAGNOSE_TEXT)[1]),
    ).toBe(SHORTEST_HIDDEN_VALUE);
    expect(DIAGNOSE_TEXT).toContain(`"${REDACTED}"`);
  });

  test("each rule's posix form is an extended regular expression every awk reads: lower case, no escape, no interval, no lookaround", () => {
    for (const rule of PATTERNS.secretsInText) {
      for (const part of [
        rule.posix.match,
        rule.posix.keep,
        rule.posix.separator,
      ]) {
        expect({
          rule: rule.name,
          part,
          lower: part === part.toLowerCase(),
        }).toEqual({
          rule: rule.name,
          part,
          lower: true,
        });
        expect({ rule: rule.name, part }).not.toEqual({
          rule: rule.name,
          part: expect.stringMatching(/\\|\(\?|\{[0-9]/),
        });
      }
    }
  });

  const AWKS = [
    ["this machine's awk", which("awk")],
    ["gawk", which("gawk")],
    ["mawk", which("mawk")],
    ["BusyBox's awk", BUSYBOX ? "busybox" : ""],
  ].filter((entry) => {
    return entry[1] !== "";
  });

  // What scrub_text makes of the lines under the awk given, with the values it would have read.
  const scrubTextUnder = (awk, lines, values) => {
    const folder = fs.mkdtempSync(path.join(os.tmpdir(), "scrub-text-"));
    const bin = path.join(folder, "bin");

    try {
      fs.mkdirSync(bin);

      if (awk === "busybox") {
        fs.writeFileSync(
          path.join(bin, "awk"),
          `#!/bin/sh\nexec '${BUSYBOX}' awk "$@"\n`,
          { mode: 0o755 },
        );
      } else {
        fs.symlinkSync(awk, path.join(bin, "awk"));
      }

      fs.writeFileSync(path.join(folder, "lines.txt"), `${lines.join("\n")}\n`);

      // Its functions alone (DIAGNOSE_SOURCE_ONLY).
      const result = spawnSync(
        "bash",
        [
          "--norc",
          "-c",
          'script="$1"; lines="$2"; set --; . "$script"; BUNDLE_SECRET_VALUES="$VALUES"; scrub_text < "$lines"',
          "scrub",
          F.DIAGNOSE,
          path.join(folder, "lines.txt"),
        ],
        {
          cwd: folder,
          encoding: "utf8",
          env: {
            PATH: `${bin}:${process.env.PATH}`,
            DIAGNOSE_SOURCE_ONLY: "1",
            VALUES: values.join("\n"),
            LC_ALL: "C",
          },
        },
      );

      return {
        stderr: result.stderr,
        lines: result.stdout.split("\n").slice(0, lines.length),
      };
    } finally {
      fs.rmSync(folder, { recursive: true, force: true });
    }
  };

  test.each(AWKS)(
    "under %s, scrub_text gives each line of the corpus as the doctor's scrub does",
    (_label, awk) => {
      const result = scrubTextUnder(
        awk,
        CORPUS.lines.map((line) => {
          return line.text;
        }),
        CORPUS.hidden,
      );

      expect(result.stderr).toBe("");
      expect(result.lines).toEqual(
        CORPUS.lines.map((line) => {
          return line.scrubbed;
        }),
      );
    },
  );

  /*
   * Its copies of awsAccessKey and jwt look for a key id and a JWT where
   * JavaScript's do, at a word boundary, and not inside a token or a
   * host's name (the corpus holds both), and also just after a URL-encoded
   * character, where they found them before they had a boundary (#13408).
   * The doctor and the App leave these two as they are.
   */
  test.each(AWKS)(
    "under %s, scrub_text still hides a key id or a JWT just after a URL-encoded character (#13408)",
    (_label, awk) => {
      const result = scrubTextUnder(
        awk,
        [
          "GET /cb?next=%2Fhome%3Ftoken%3DeyJhbGciOiJIUzI1NiJ9.eyJzdWIiOiIxIn0.c2lnbmF0dXJl 302",
          "GET /x?u=https%3A%2F%2Fb.s3.amazonaws.com%2Fx%3FX-Amz-Credential%3DAKIAIOSFODNN7EXAMPLE%252F20261208 403",
        ],
        [],
      );

      expect(result.stderr).toBe("");
      expect(result.lines).toEqual([
        "GET /cb?next=%2Fhome%3Ftoken%3D***REDACTED-JWT*** 302",
        "GET /x?u=https%3A%2F%2Fb.s3.amazonaws.com%2Fx%3FX-Amz-Credential%3D***REDACTED***%252F20261208 403",
      ]);
    },
  );
});

describe("./diagnose.sh --bundle", () => {
  const expectTheArchiveOfARelease = (result) => {
    expect(result.archives.length).toBe(1);

    const archive = result.archives[0];

    expect(archive.name).toMatch(
      /^oneuptime-support-oneuptime\.example\.com-[0-9]{8}T[0-9]{6}Z\.tar\.gz$/,
    );
    // Its owner's alone, each file and folder in it too.
    expect(archive.mode).toBe(0o600);
    expect(
      archive.entries
        .filter((entry) => {
          return entry.mode !== (entry.type === "folder" ? 0o700 : 0o600);
        })
        .map((entry) => {
          return `${entry.path} ${entry.mode.toString(8)}`;
        }),
    ).toEqual([]);
    expect(leaksOf(archive)).toEqual([]);
    expect(result.stdout).toContain(
      "Nothing was sent anywhere: attach it to your support request yourself.",
    );

    return filesOf(archive);
  };

  test("a release whose worker crash-loops: its describe, the events and its previous log, every container's log, the Helm values and the app's environment redacted, the versions, and OneUptime's own bundle", () => {
    const loggedAt = F.ago(F.MINUTE);
    const result = F.runDiagnose(releaseInTrouble({ loggedAt }), ["--bundle"], {
      helm: { values: VALUES },
    });
    const files = expectTheArchiveOfARelease(result);

    expect(result.unanswered).toBe("");
    expect(Object.keys(files).sort()).toEqual(
      FILES_OF_A_RELEASE_IN_TROUBLE.concat(["config/values.yaml"]).sort(),
    );

    // The pod that is not ready: why, what Kubernetes said, and what it said before it last stopped.
    expect(files[`containers/${WORKER}.describe.txt`]).toContain(
      "Restart Count:  7",
    );
    expect(files[`containers/${WORKER}.describe.txt`]).toContain(
      "CrashLoopBackOff",
    );
    expect(files["containers/events.txt"]).toContain(
      `BackOff   pod/${WORKER}   Back-off restarting failed container`,
    );
    expect(files[`containers/${WORKER}.oneuptime-worker.previous.log`]).toBe(
      [
        `$ kubectl logs ${WORKER} -c oneuptime-worker --previous --tail=1000 --timestamps`,
        // Each line after its time, as kubectl logs --timestamps prints it.
        `${loggedAt} Error: connect postgres://postgres:***REDACTED***@oneuptime-postgresql:5432/oneuptimedb`,
        `${loggedAt} key was ${REDACTED}`,
        `${loggedAt} Authorization: Bearer ***REDACTED***`,
        "",
      ].join("\n"),
    );
    // A ClickHouse user's password and an S3 secret key, which only the patterns find (#13399).
    expect(files["containers/oneuptime-clickhouse-0.clickhouse.log"]).toContain(
      [
        `${loggedAt} executeQuery: CREATE USER app IDENTIFIED WITH sha256_password BY '***REDACTED***'`,
        `${loggedAt} executeQuery: SELECT * FROM s3('https://bucket.s3.amazonaws.com/x.csv', '***REDACTED***', '***REDACTED***')`,
        // A table function's and a database engine's password, an S3 session token and an Azure key; the host, database and table kept (#13408).
        `${loggedAt} executeQuery: SELECT * FROM mysql('db:3306', 'shop', 'orders', 'reader', '***REDACTED***') JOIN remoteSecure('ch-2:9440', shop.t, 'reader', '***REDACTED***', rand()) USING (id)`,
        `${loggedAt} executeQuery: CREATE DATABASE pg_db ENGINE = PostgreSQL('pg:5432', 'shop', 'reader', '***REDACTED***', 'schema_name', 1)`,
        `${loggedAt} executeQuery: SELECT * FROM s3('https://bucket.s3.amazonaws.com/y.csv', '***REDACTED***', '***REDACTED***', '***REDACTED***', 'CSV')`,
        `${loggedAt} executeQuery: SELECT * FROM azureBlobStorage('https://acct.blob.core.windows.net', 'c', 'x.csv', 'acct', '***REDACTED***', 'CSV') UNION ALL SELECT * FROM azureBlobStorage('DefaultEndpointsProtocol=https;AccountName=acct;AccountKey=***REDACTED***;EndpointSuffix=core.windows.net', 'c', 'x.csv')`,
      ].join("\n"),
    );
    expect(files["containers/get.txt"]).toContain("$ kubectl get pods -o wide");
    expect(files["containers/get.txt"]).toContain(
      `${WORKER}   0/1   CrashLoopBackOff   7`,
    );

    // The Helm values and the app's environment: each secret's value [redacted], the rest as it is.
    expect(files["config/values.yaml"]).toBe(
      [
        "# helm get values oneuptime -n oneuptime: [redacted] stands for each value that is secret",
        "host: oneuptime.example.com",
        `oneuptimeSecret: ${REDACTED}`,
        `encryptionSecret: ${REDACTED}`,
        "postgresql:",
        "  auth:",
        `    username: ${REDACTED}`,
        `    password: ${REDACTED}`,
        "smtp:",
        "  host: smtp.example.com",
        `  password: ${REDACTED}`,
        "  enabled: true",
        "extraEnv:",
        "- name: LOG_LEVEL",
        "  value: debug",
        "- name: MY_API_TOKEN",
        `  value: ${REDACTED}`,
        "ssl:",
        `  certificate: ${REDACTED}`,
        `    ${REDACTED}`,
        `    ${REDACTED}`,
        `    ${REDACTED}`,
        "",
      ].join("\n"),
    );
    expect(files["config/app-environment.txt"]).toBe(
      [
        "# The environment the oneuptime-app Deployment gives its containers, as kubectl describe shows it: [redacted] stands for each value that is secret",
        "HOST:  oneuptime.example.com",
        `SMTP_PASSWORD:  ${REDACTED}`,
        "ONEUPTIME_SECRET:  <set to the key 'oneuptime-secret' in secret/oneuptime-secrets>",
        "",
      ].join("\n"),
    );

    // OneUptime's own bundle and checks, still JSON.
    expect(JSON.parse(files["bundle.json"])).toEqual({
      version: "18.4.0",
      note: `a ${REDACTED} b`,
      doctor: { findings: [], checked: ["postgres"] },
    });
    expect(JSON.parse(files["doctor.json"])).toEqual({
      findings: [],
      checked: ["postgres"],
    });

    expect(files["versions.txt"]).toContain("v3.16.2");
    expect(files["versions.txt"]).toContain("oneuptime-18.4.0");
    expect(files["versions.txt"]).toContain("oneuptime/app:18.4.0");
    expect(result.helm).toContain("get values oneuptime -n oneuptime -o yaml");

    // What the script said, and what the archive holds.
    expect(files["report.txt"]).toContain("  SUMMARY");
    expect(files["report.txt"]).toContain(
      `This is ${result.archives[0].name}, written by diagnose.sh --bundle at`,
    );
    expect(files["report.txt"]).toContain(
      `  ${"containers/".padEnd(18)} kubectl get of the release's pods`,
    );
  });

  (BUSYBOX ? test : test.skip)("with BusyBox's tools, the same archive", () => {
    // Both releases logged their lines at the same time.
    const loggedAt = F.ago(F.MINUTE);
    const here = F.runDiagnose(releaseInTrouble({ loggedAt }), ["--bundle"], {
      helm: { values: VALUES },
    });
    const result = F.runDiagnose(releaseInTrouble({ loggedAt }), ["--bundle"], {
      helm: { values: VALUES },
      userland: "busybox",
    });
    const files = expectTheArchiveOfARelease(result);
    const hereFiles = filesOf(here.archives[0]);

    expect(Object.keys(files).sort()).toEqual(Object.keys(hereFiles).sort());

    // The same, but for what names the time and the tools.
    for (const name of Object.keys(files)) {
      if (name !== "report.txt" && name !== "versions.txt") {
        expect({ name, text: files[name] }).toEqual({
          name,
          text: hereFiles[name],
        });
      }
    }
  });

  test("with no helm, and a Role that reads no Secret: what it could not read is named, and the secrets the settings and patterns find are still hidden", () => {
    const cluster = releaseInTrouble({ patternsAlone: true });

    cluster.refused = (cluster.refused || []).concat(["get secrets"]);

    const result = F.runDiagnose(cluster, ["--bundle"]);
    const files = expectTheArchiveOfARelease(result);

    expect(Object.keys(files)).not.toContain("config/values.yaml");
    expect(files["report.txt"]).toContain(
      "  Not in it: config/values.yaml, the Helm values, as helm is not installed on this computer.",
    );
    expect(files["report.txt"]).toContain(
      "  Kubernetes did not let it read the Secrets oneuptime-secrets, oneuptime-postgresql,",
    );
    expect(
      files[`containers/${WORKER}.oneuptime-worker.previous.log`],
    ).toContain(`VALKEY_PASSWORD = ${REDACTED} refused`);
  });

  /*
   * The troubleshooting guide's Role reads no Secret but the databases', and
   * lists no Deployment, StatefulSet or Job: the archive says what it could
   * not read, and the secrets the databases' Secrets hold, the settings name
   * and the patterns find are still hidden. (A value of <release>-secrets
   * written bare in a log is not: the Role keeps the cluster key from
   * whoever runs the script, and so from the script.)
   */
  test("under the troubleshooting guide's Role, with no helm: what the Role did not let it read is named, and no secret is in the archive", () => {
    const guide = fs.readFileSync(
      path.join(
        REPO_ROOT,
        "HelmChart/Public/oneuptime/docs/troubleshooting.md",
      ),
      "utf8",
    );
    /*
     * The one YAML block of it that holds a Role: its other YAML blocks are
     * the chart's values, such as the extraEnv that keeps pods running after
     * an uncaught exception (#12922).
     */
    const fences = (guide.match(/```yaml\n[\s\S]*?```/g) || []).filter(
      (fence) => {
        return /^kind: Role$/m.test(fence);
      },
    );

    expect(fences).toHaveLength(1);

    const role = yaml
      .loadAll(fences[0].replace(/^```yaml\n|```$/g, ""))
      .find((document) => {
        return document.kind === "Role";
      });
    const cluster = releaseInTrouble({ patternsAlone: true });

    cluster.rules = role.rules;
    cluster.contextNamespace = "oneuptime";

    const result = F.runDiagnose(cluster, ["--bundle"]);
    const files = expectTheArchiveOfARelease(result);

    expect(files["containers/get.txt"]).toContain(
      "$ kubectl get statefulsets -o wide\n(failed: ",
    );
    expect(files["report.txt"]).toContain(
      "  Kubernetes did not let it read the Secrets oneuptime-secrets, oneuptime-postgresql-cnpg-superuser,",
    );
    expect(files["config/app-environment.txt"]).toContain(
      `SMTP_PASSWORD:  ${REDACTED}`,
    );
    expect(Object.keys(files)).toContain(
      `containers/${WORKER}.oneuptime-worker.previous.log`,
    );
  });

  test("when the app pod cannot give its bundle: the archive says why, and holds the rest", () => {
    const result = F.runDiagnose(
      releaseInTrouble({
        appAnswer: "ERROR|the app answered HTTP 503\n",
      }),
      ["--bundle"],
      { helm: { values: VALUES } },
    );
    const files = expectTheArchiveOfARelease(result);

    expect(Object.keys(files)).not.toContain("bundle.json");
    expect(Object.keys(files)).not.toContain("doctor.json");
    expect(files["report.txt"]).toContain(
      "  Not in it: doctor.json and bundle.json, as the app answered HTTP 503.",
    );
    expect(Object.keys(files)).toContain(
      `containers/${WORKER}.oneuptime-worker.previous.log`,
    );
  });

  test("an exec into the app pod that does not end in time is stopped, and the archive says the app pod did not answer, as for diagnose.sh's own checks (#12760)", () => {
    const folder = fs.mkdtempSync(
      path.join(os.tmpdir(), "diagnose-bundle-slow-"),
    );

    try {
      const startedAt = Date.now();
      // Its functions alone (DIAGNOSE_SOURCE_ONLY), with an app pod whose exec hangs after its first line.
      const result = spawnSync(
        "bash",
        [
          "--norc",
          "-c",
          [
            // Its report to /dev/null, so the folder holds only what bundle_from_app leaves.
            'script="$1"; set --; . "$script" --no-color --output /dev/null',
            "RELEASE=oneuptime",
            "SUPPORT_BUNDLE_TIMEOUT=2",
            `first_ready_pod() { printf '%s' "oneuptime-app-abc"; }`,
            "kc_exec() { echo BUNDLE; sleep 20; echo '{}'; }",
            'bundle_from_app "$PWD"',
            'printf "%s" "$BUNDLE_NOTES"',
            // What it printed before it was stopped is not kept.
            'echo "left in its folder: [$(ls -A "$PWD")]"',
          ].join("\n"),
          "slow",
          F.DIAGNOSE,
        ],
        {
          cwd: folder,
          encoding: "utf8",
          env: {
            PATH: process.env.PATH,
            HOME: folder,
            DIAGNOSE_SOURCE_ONLY: "1",
          },
        },
      );

      expect(Date.now() - startedAt).toBeLessThan(10000);
      expect(result.stdout).toContain(
        "  Not in it: doctor.json and bundle.json, as the app pod did not answer within 2 seconds.\nleft in its folder: []\n",
      );
    } finally {
      fs.rmSync(folder, { recursive: true, force: true });
    }
  });

  test("the app pod's bundle script is run under SUPPORT_BUNDLE_TIMEOUT, 130 seconds, longer than the 120 it gives the app", () => {
    expect(DIAGNOSE_TEXT).toContain("\nSUPPORT_BUNDLE_TIMEOUT=130\n");
    expect(DIAGNOSE_TEXT).toContain(
      'run_within "$SUPPORT_BUNDLE_TIMEOUT" kc_exec "$pod" node -e "$SUPPORT_BUNDLE_SCRIPT" > "$dir/.answer"',
    );
    expect(DIAGNOSE_TEXT).toContain(
      'console.log("ERROR|the app did not answer within 2 minutes");\n  process.exit(0);\n}, 120000).unref();',
    );
  });

  test("without --bundle, it writes no archive, and says it can", () => {
    const result = F.runDiagnose(releaseInTrouble(), []);

    expect(result.archives).toEqual([]);
    expect(result.stdout).toContain(
      "Or run this again with --bundle, and attach the one archive it writes",
    );
  });

  /*
   * An archive it cannot write is a check that could not run: said, and
   * the run exits 2 when nothing is critical, as npm run doctor -- --bundle
   * does. Its finding has its own stable id, before its component and its
   * words, as every finding's (#12821).
   */
  test.each([["tar"], ["gzip"]])(
    "on a computer without %s: it says the archive could not be written, writes none, and a healthy release exits 2",
    (tool) => {
      const result = F.runDiagnose(F.healthyCluster(), ["--bundle"], {
        without: [tool],
      });

      expect(result.status).toBe(2);
      expect(result.stdout).toContain(
        "SKIP  The support bundle could not be written: this computer has no tar or no gzip",
      );
      expect(result.archives).toEqual([]);
      expect(DIAGNOSE_TEXT).toContain(
        'add_finding "SKIP" "support-bundle-not-written" "bundle" "The support bundle could not be written: $1" \\\n    "Run this again with --bundle from a folder you can write to, with tar and gzip on the PATH."\n',
      );
    },
  );

  /*
   * The archive holds the report diagnose.sh prints, as report.txt, and
   * --json and --quiet print none (#12821): the pair is refused before the
   * cluster is asked anything, in either order, as npm run doctor refuses
   * it - never an archive without its report, or a --json run that
   * silently writes none.
   */
  test.each([["--json"], ["--quiet"]])(
    "it does not run with %s: it says why, asks the cluster nothing and writes no archive",
    (flag) => {
      for (const args of [
        ["--bundle", flag],
        [flag, "--bundle"],
      ]) {
        const result = F.runDiagnose(releaseInTrouble(), args);

        expect({ args, status: result.status }).toEqual({ args, status: 2 });
        expect(result.stderr).toContain(
          `--bundle puts the report it prints in the archive it writes, so it does not run with ${flag}.`,
        );
        expect(result.stderr).toContain(
          "--bundle on its own, and attach the archive it writes.",
        );
        expect(result.stdout).toBe("");
        expect(result.report).toBe("");
        expect(result.calls).toBe("");
        expect(result.archives).toEqual([]);
      }
    },
  );
});

/*
 * The SQL of a running query holds what users searched for and wrote: the
 * report names each query's kind, unless --include-queries is given.
 */
describe("the queries running in PostgreSQL and ClickHouse", () => {
  const withQueries = () => {
    const cluster = F.healthyCluster();

    cluster.exec.unshift(
      {
        pod: "^oneuptime-postgresql-0$",
        command: "left\\(query, 200\\)",
        stdout:
          " 4242 |   95 | active | SELECT * FROM \"User\" WHERE email = 'jane@example.com'\n",
      },
      {
        pod: "^oneuptime-postgresql-0$",
        command: "upper\\(substring\\(query from '\\[A-Za-z\\]\\+'\\)\\)",
        stdout: " 4242 |   95 | active | SELECT\n",
      },
      {
        pod: "^oneuptime-clickhouse-0$",
        command: "left\\(query, 160\\) FROM system.processes",
        stdout:
          "45.2\t1.20 GiB\tSELECT body FROM Log WHERE body LIKE '%jane%'\n",
      },
      {
        pod: "^oneuptime-clickhouse-0$",
        command:
          "upper\\(extract\\(query, '\\[A-Za-z\\]\\+'\\)\\) FROM system.processes",
        stdout: "45.2\t1.20 GiB\tSELECT\n",
      },
    );

    return cluster;
  };

  test("by default, the kind of each query alone: its text is never asked for", () => {
    const result = F.runDiagnose(withQueries(), []);

    expect(result.report).toContain(
      "Top in-flight queries (pid | seconds | state | kind of query; --include-queries shows its text):",
    );
    expect(result.report).toContain("4242 |   95 | active | SELECT\n");
    expect(result.report).toContain(
      "Top in-flight Clickhouse queries (secs | memory | kind of query; --include-queries shows its text):",
    );
    expect(result.report).not.toContain("jane");
    expect(result.calls).not.toContain("left(query");
  });

  test("with --include-queries, their text", () => {
    const result = F.runDiagnose(withQueries(), ["--include-queries"]);

    expect(result.report).toContain(
      "Top in-flight queries (pid | seconds | state | query):",
    );
    expect(result.report).toContain(
      "SELECT * FROM \"User\" WHERE email = 'jane@example.com'",
    );
    expect(result.report).toContain(
      "SELECT body FROM Log WHERE body LIKE '%jane%'",
    );
  });
});

(RUN_IMAGES ? describe.each(IMAGES) : describe.skip.each(IMAGES))(
  "./diagnose.sh --bundle in %s",
  (image) => {
    test("writes the same archive with bash and BusyBox alone, but for the Helm values, as the image has no helm", () => {
      // What the bundle quotes is a Secret's, which it reads without helm.
      const result = F.runDiagnose(
        releaseInTrouble({ bundleQuotes: SECRETS.postgres }),
        ["--bundle"],
        { helm: { values: VALUES }, image: image },
      );

      expect(result.error).toBeUndefined();
      expect(result.archives.length).toBe(1);

      const files = expectTheImageArchive(result.archives[0]);

      expect(Object.keys(files).sort()).toEqual(
        FILES_OF_A_RELEASE_IN_TROUBLE.slice().sort(),
      );
      expect(files["report.txt"]).toContain(
        "  Not in it: config/values.yaml, the Helm values, as helm is not installed on this computer.",
      );
    });
  },
);

// An image run's archive: its owner's alone, with no secret in it.
const expectTheImageArchive = (archive) => {
  expect(archive.mode).toBe(0o600);
  expect(leaksOf(archive)).toEqual([]);

  return filesOf(archive);
};
