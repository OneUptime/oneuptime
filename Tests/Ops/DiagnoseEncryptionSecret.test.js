"use strict";

/**
 * HelmChart/Public/diagnose.sh names ENCRYPTION_SECRET when it is why
 * OneUptime's pods stopped (#12874).
 *
 * A pod whose ENCRYPTION_SECRET does not read the key check the database
 * keeps logs one line naming ENCRYPTION_SECRET and stops at start - the app,
 * a worker, the migrate Job - so the server is not there to say it. The
 * script reads the log, and the log before the last restart, of each
 * OneUptime pod that is not running well, and says which pods stopped and
 * which value to set back.
 *
 * diagnose.sh is sourced (DIAGNOSE_SOURCE_ONLY=1) with a fake kubectl: no
 * cluster is reached.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");

const REPO_ROOT = path.resolve(__dirname, "../..");
const DIAGNOSE = path.join(REPO_ROOT, "HelmChart/Public/diagnose.sh");
const SOURCE = fs.readFileSync(DIAGNOSE, "utf8");

// What Common/Server/Utils/EncryptionKeyCheck.ts logs, first line of the reason.
const LOGGED =
  "ENCRYPTION_SECRET is not the key this database was encrypted with: stored credentials read as empty, password sign-ins fail, and API, probe and ingestion keys do not match. Set ENCRYPTION_SECRET back to the value it had when the data was written (your config.env backup, the <release>-secrets Secret, or your secret store). OneUptime did not start, so nothing is written with the wrong key. To start it with this key anyway, set ALLOW_ENCRYPTION_SECRET_MISMATCH to true.";

/*
 * Runs check_encryption_secret_logs against a cluster whose pods are
 * `pods` ("name phase ready restarts" lines) and whose logs are `logs`
 * (name -> text, name:previous -> the log before the last restart), and
 * prints each finding it added. `keyFileEntries` is what the app
 * Deployment's ENCRYPTION_SECRET_FILE entries read as, a "value|valueFrom"
 * line each ("" for none); undefined, the Deployment cannot be read.
 */
const runCheck = (pods, logs, keyFileEntries) => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "diagnose-key-"));

  try {
    fs.writeFileSync(path.join(directory, "pods.txt"), pods.join("\n"));

    for (const name of Object.keys(logs)) {
      fs.writeFileSync(path.join(directory, `${name}.log`), logs[name]);
    }

    if (keyFileEntries !== undefined) {
      fs.writeFileSync(path.join(directory, "key-file.txt"), keyFileEntries);
    }

    const script = [
      `DIAGNOSE_SOURCE_ONLY=1 source "${DIAGNOSE}" --no-color --output /dev/null`,
      "NAMESPACE=oneuptime",
      "RELEASE=oneuptime",
      "kc() {",
      `  echo "$*" >> "${directory}/calls.txt"`,
      '  if [ "$1" = "get" ] && [ "$2" = "pods" ]; then',
      `    cat "${directory}/pods.txt"; return 0`,
      "  fi",
      '  if [ "$1" = "get" ] && [ "$2" = "deployment" ]; then',
      `    [ -f "${directory}/key-file.txt" ] && cat "${directory}/key-file.txt" && return 0`,
      '    echo "Error from server (Forbidden): deployments.apps \\"$3\\" is forbidden" >&2',
      "    return 1",
      "  fi",
      '  if [ "$1" = "logs" ]; then',
      '    local name="$2"',
      '    case "$*" in *--previous*) name="$2:previous" ;; esac',
      `    [ -f "${directory}/$name.log" ] && cat "${directory}/$name.log" && return 0`,
      "    return 1",
      "  fi",
      "  return 1",
      "}",
      "check_encryption_secret_logs",
      'for f in "${FINDINGS[@]}"; do echo "FINDING $f"; done',
    ].join("\n");
    const result = spawnSync("bash", ["--norc", "-c", script], {
      cwd: directory,
      encoding: "utf8",
      env: { PATH: process.env.PATH, HOME: directory },
    });
    const calls = fs.existsSync(path.join(directory, "calls.txt"))
      ? fs.readFileSync(path.join(directory, "calls.txt"), "utf8")
      : "";

    return {
      status: result.status,
      stdout: result.stdout,
      stderr: result.stderr,
      findings: result.stdout
        .split("\n")
        .filter((line) => {
          return line.startsWith("FINDING ");
        })
        .map((line) => {
          return line.slice("FINDING ".length);
        }),
      calls: calls,
    };
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
};

const hasBash = spawnSync("bash", ["--version"]).status === 0;
const describeWithBash = hasBash ? describe : describe.skip;

describe("diagnose.sh", () => {
  test("looks for the line OneUptime logs, as it logs it", () => {
    expect(SOURCE).toContain(
      'ENCRYPTION_SECRET_MISMATCH_LINE="ENCRYPTION_SECRET is not the key this database was encrypted with"',
    );
    expect(
      LOGGED.startsWith(
        "ENCRYPTION_SECRET is not the key this database was encrypted with",
      ),
    ).toBe(true);
  });

  test("runs the check right after the pods' health, under its heading, before it asks the app pod", () => {
    const main = SOURCE.slice(SOURCE.lastIndexOf("\ndiscover\n"));

    expect(
      main.indexOf("check_pod_health\ncheck_encryption_secret_logs\n"),
    ).not.toBe(-1);
    expect(main.indexOf("check_encryption_secret_logs")).toBeLessThan(
      main.indexOf("check_server_findings"),
    );
  });
});

describeWithBash("diagnose.sh reads the pods that stopped", () => {
  test("a crash-looping app pod and a failed migrate Job, from their logs: one critical finding naming both, with the value to set back", () => {
    const result = runCheck(
      [
        "oneuptime-app-7c9d Running false 4",
        "oneuptime-worker-5f2a Running true 0",
        "oneuptime-migrate-x1 Failed false 0",
      ],
      {
        "oneuptime-app-7c9d": "Booting\n",
        "oneuptime-app-7c9d:previous": `${LOGGED}\nApp Init Failed:\n`,
        "oneuptime-migrate-x1": `${LOGGED}\nMigrate failed:\n`,
        "oneuptime-worker-5f2a": `${LOGGED}\n`,
      },
    );

    expect(result.status).toBe(0);
    expect(result.findings).toHaveLength(1);

    const [severity, component, message, action] =
      result.findings[0].split("|");

    expect(severity).toBe("CRIT");
    expect(component).toBe("encryption-secret");
    expect(message).toContain(
      "ENCRYPTION_SECRET is not the key this database was encrypted with, so these pods stopped at start: oneuptime-app-7c9d, oneuptime-migrate-x1.",
    );
    // The worker is running and ready: started anyway, the server says so.
    expect(message).not.toContain("oneuptime-worker-5f2a");
    expect(action).toContain("encryptionSecret");
    expect(action).toContain("oneuptime-secrets");
    expect(action).toContain(
      "https://oneuptime.com/docs/self-hosted/secrets#when-encryption_secret-does-not-match-the-database",
    );
    // Only the pods that are not running well are read.
    expect(result.calls).not.toContain("logs oneuptime-worker-5f2a");
  });

  test("pods that stopped for another reason, or none: nothing about ENCRYPTION_SECRET", () => {
    expect(
      runCheck(["oneuptime-app-7c9d Running false 2"], {
        "oneuptime-app-7c9d:previous":
          "Error: connect ECONNREFUSED 10.0.0.5:5432\n",
      }).findings,
    ).toEqual([]);
    expect(runCheck([], {}).findings).toEqual([]);
    expect(runCheck(["oneuptime-app-7c9d Pending"], {}).findings).toEqual([]);
  });
});

/*
 * #13102: with ENCRYPTION_SECRET_FILE set (#12881), the pods read the key
 * from that file, which wins over the chart's Secret, and only as they start:
 * the values and helm upgrade the fix names otherwise change nothing.
 */
describeWithBash("diagnose.sh says where the pods read the key from", () => {
  const STOPPED_APP = [
    ["oneuptime-app-7c9d Running false 4"],
    { "oneuptime-app-7c9d:previous": `${LOGGED}\nApp Init Failed:\n` },
  ];
  const GUIDE =
    "https://oneuptime.com/docs/self-hosted/secrets#when-encryption_secret-does-not-match-the-database";
  const SET_IT_BACK =
    "Set ENCRYPTION_SECRET back to the value it had when the data was written: the chart's encryptionSecret, the encryption-secret key of the oneuptime-secrets Secret, or your secret store (externalSecrets.encryptionSecret). Then run helm upgrade.";

  const findingOf = (keyFileEntries) => {
    const result = runCheck(STOPPED_APP[0], STOPPED_APP[1], keyFileEntries);

    expect(result.findings).toHaveLength(1);
    const [severity, component, message, action] =
      result.findings[0].split("|");

    return { severity, component, message, action, calls: result.calls };
  };

  test("a key in a file: the finding names the file, and the fix is the file's source and a restart", () => {
    const finding = findingOf("/mnt/secrets/encryption-secret|\n");

    expect(finding.severity).toBe("CRIT");
    expect(finding.component).toBe("encryption-secret");
    expect(finding.message).toBe(
      "ENCRYPTION_SECRET, read from /mnt/secrets/encryption-secret (ENCRYPTION_SECRET_FILE), is not the key this database was encrypted with, so these pods stopped at start: oneuptime-app-7c9d. Stored credentials read as empty, password sign-ins fail, and API, probe and ingestion keys do not match.",
    );
    expect(finding.action).toBe(
      `Put the value ENCRYPTION_SECRET had when the data was written back in that file's source, such as your secret store: the file wins over the chart's encryptionSecret, and helm upgrade does not change it. Then restart OneUptime's pods, which read the file only as they start: kubectl -n oneuptime rollout restart deployment. ${GUIDE}`,
    );
    // Read from the app Deployment's own environment.
    expect(finding.calls).toContain(
      'get deployment oneuptime-app -o jsonpath={range .spec.template.spec.containers[0].env[?(@.name=="ENCRYPTION_SECRET_FILE")]}{.value}|{.valueFrom}{"\\n"}{end}',
    );
  });

  test("set twice, the last entry is the one the pods have; around the path, spaces are not part of it", () => {
    expect(
      findingOf("/mnt/old/encryption-secret|\n  /mnt/secrets/key  |\n").message,
    ).toContain(
      "ENCRYPTION_SECRET, read from /mnt/secrets/key (ENCRYPTION_SECRET_FILE), is not the key",
    );
  });

  test("a path from a Secret or ConfigMap (valueFrom), which it does not read: the file, without its path", () => {
    const finding = findingOf(
      '|{"configMapKeyRef":{"key":"path","name":"key-file"}}\n',
    );

    expect(finding.message).toContain(
      "ENCRYPTION_SECRET, read from the file ENCRYPTION_SECRET_FILE names, is not the key",
    );
    expect(finding.action).toContain("back in that file's source");
  });

  test("no ENCRYPTION_SECRET_FILE, or a blank one, which OneUptime ignores: the values and helm upgrade, as before", () => {
    for (const entries of ["", "  |\n", "/mnt/secrets/key|\n|\n"]) {
      const finding = findingOf(entries);

      expect(finding.message).toBe(
        "ENCRYPTION_SECRET is not the key this database was encrypted with, so these pods stopped at start: oneuptime-app-7c9d. Stored credentials read as empty, password sign-ins fail, and API, probe and ingestion keys do not match.",
      );
      expect(finding.action).toBe(`${SET_IT_BACK} ${GUIDE}`);
    }
  });

  test("a Deployment it cannot read: the values, and the file's source in case extraEnv names one", () => {
    const finding = findingOf(undefined);

    expect(finding.message).toContain(
      "ENCRYPTION_SECRET is not the key this database was encrypted with, so these pods stopped at start: oneuptime-app-7c9d.",
    );
    expect(finding.action).toBe(
      `${SET_IT_BACK} If extraEnv sets ENCRYPTION_SECRET_FILE, the pods read the key from that file instead: put the value back in the file's source, then restart them: kubectl -n oneuptime rollout restart deployment. ${GUIDE}`,
    );
  });

  test("no pod stopped for the key: the Deployment is not read", () => {
    const result = runCheck(
      ["oneuptime-app-7c9d Running true 0"],
      {},
      "/mnt/secrets/encryption-secret|\n",
    );

    expect(result.findings).toEqual([]);
    expect(result.calls).not.toContain("get deployment");
  });
});
