"use strict";

/**
 * `npm run doctor` tries BACKUP_OFFSITE_DESTINATION before a night's copy
 * does (Scripts/Install/BackupOffsiteCheck.js, #12899): it runs
 * Scripts/Install/BackupOffsite.sh --test - tested in
 * BackupRestoreScripts.test.js - which writes, reads, lists and deletes a
 * test file there, and says what came of it:
 *   - with the setting empty, nothing is tried and nothing said;
 *   - all four worked: a tick, in the test's words;
 *   - one did not: worth a look, with what the test said;
 *   - it could not try - no Docker, too slow, stopped - a note, never a
 *     fault;
 *   - whatever the test said, no key and no passphrase is ever shown.
 */

const {
  SECRET_SETTINGS,
  TEST_TIMEOUT_MS,
  checkOffsite,
  hidden,
} = require("../../Scripts/Install/BackupOffsiteCheck");

const S3 = [
  "BACKUP_OFFSITE_DESTINATION=s3://my-bucket/oneuptime",
  "BACKUP_OFFSITE_ACCESS_KEY_ID=AKIAOFFSITEEXAMPLE",
  "BACKUP_OFFSITE_SECRET_ACCESS_KEY=offsite/secret+key",
  "BACKUP_OFFSITE_PASSPHRASE=correct horse battery staple",
];
const SECRETS = [
  "AKIAOFFSITEEXAMPLE",
  "offsite/secret+key",
  "correct horse battery staple",
];

// config.env's settings, as Doctor.js reads them: a Map.
const settingsOf = (lines) => {
  return new Map(
    lines.map((line) => {
      return [
        line.slice(0, line.indexOf("=")),
        line.slice(line.indexOf("=") + 1),
      ];
    }),
  );
};

// What the doctor says when the test answers `answer` (or throws it), and the runs of the test.
const checkWith = (lines, answer) => {
  const calls = [];
  const settings = settingsOf(lines);
  const result = checkOffsite({
    folder: "/opt/oneuptime",
    settings: settings,
    env: Object.assign({ PATH: "/usr/bin:/bin" }, Object.fromEntries(settings)),
    run: (folder, env) => {
      calls.push({ folder: folder, env: env });

      if (answer instanceof Error) {
        throw answer;
      }

      return answer;
    },
  });

  return { calls: calls, findings: result.findings };
};

describe("npm run doctor and BACKUP_OFFSITE_DESTINATION (#12899)", () => {
  test("empty, as it ships: nothing is tried, and nothing said", () => {
    for (const lines of [
      [],
      ["BACKUP_OFFSITE_DESTINATION="],
      ["BACKUP_OFFSITE_DESTINATION=  "],
    ]) {
      const checked = checkWith(lines, { status: 0, stdout: "", stderr: "" });

      expect(checked.calls).toEqual([]);
      expect(checked.findings).toEqual([]);
    }
  });

  test("set: the test runs in the OneUptime folder, with config.env's settings", () => {
    const checked = checkWith(S3, { status: 0, stdout: "", stderr: "" });

    expect(checked.calls).toHaveLength(1);
    expect(checked.calls[0].folder).toBe("/opt/oneuptime");
    expect(checked.calls[0].env.BACKUP_OFFSITE_DESTINATION).toBe(
      "s3://my-bucket/oneuptime",
    );
  });

  test("all four worked: a tick, in the test's own words", () => {
    const checked = checkWith(S3, {
      status: 0,
      stdout:
        "npm run backup wrote, read, listed and deleted a test file at s3://my-bucket/oneuptime.\n",
      stderr: "Unable to find image 'rclone/rclone:1.68.2' locally\n",
    });

    expect(checked.findings).toEqual([
      {
        id: "backup-offsite-ok",
        level: "ok",
        message:
          "Backups are copied off this server: npm run backup wrote, read, listed and deleted a test file at s3://my-bucket/oneuptime.",
        fix: null,
        details: [],
      },
    ]);
  });

  test("one of them did not: worth a look, with what rclone said and then the test, and no key", () => {
    const checked = checkWith(S3, {
      status: 1,
      stdout:
        "npm run backup could not write a test file to s3://my-bucket/oneuptime (what rclone said is above).\n",
      stderr:
        "ERROR : rcat failed: AccessDenied for AKIAOFFSITEEXAMPLE and offsite/secret+key\n",
    });

    expect(checked.findings).toEqual([
      {
        id: "backup-offsite-failing",
        level: "warn",
        message:
          "npm run backup cannot copy backups off this server, to BACKUP_OFFSITE_DESTINATION: each backup stays on this server only, and each run ends with an error.",
        fix: "Check BACKUP_OFFSITE_DESTINATION and the BACKUP_OFFSITE_* settings beside it in config.env, as the test says above, then run npm run doctor again.",
        details: [
          "ERROR : rcat failed: AccessDenied for [hidden] and [hidden]",
          "npm run backup could not write a test file to s3://my-bucket/oneuptime (what rclone said is above).",
        ],
      },
    ]);
  });

  test("a long answer shows its last lines", () => {
    const said = Array.from({ length: 40 }, (_unused, index) => {
      return `line ${index + 1}`;
    });
    const checked = checkWith(S3, {
      status: 1,
      stdout: said.join("\n"),
      stderr: "",
    });

    expect(checked.findings[0].details).toEqual(said.slice(-12));
  });

  test("it could not try: a note, never a fault, saying why", () => {
    const noDocker = checkWith(S3, {
      status: 2,
      stdout:
        "Docker is not installed here, so copying backups off this server could not be tried.\n",
      stderr: "",
    });
    const tooSlow = checkWith(S3, {
      status: null,
      stdout: "",
      stderr: "",
      error: Object.assign(new Error("spawnSync bash ETIMEDOUT"), {
        code: "ETIMEDOUT",
      }),
    });
    const stopped = checkWith(S3, {
      status: null,
      signal: "SIGKILL",
      stdout: "",
      stderr: "",
    });
    const thrown = checkWith(
      S3,
      Object.assign(new Error("spawn bash ENOENT"), { code: "ENOENT" }),
    );

    for (const checked of [noDocker, tooSlow, stopped, thrown]) {
      expect(checked.findings).toHaveLength(1);
      expect(checked.findings[0].level).toBe("note");
      expect(checked.findings[0].message).toMatch(
        /^Whether npm run backup can copy backups off this server, to BACKUP_OFFSITE_DESTINATION, could not be checked: /,
      );
    }

    expect(noDocker.findings[0].message).toContain(
      "could not be checked: Docker could not run the test.",
    );
    expect(noDocker.findings[0].details).toEqual([
      "Docker is not installed here, so copying backups off this server could not be tried.",
    ]);
    expect(tooSlow.findings[0].message).toContain(
      "could not be checked: the test took more than three minutes.",
    );
    expect(stopped.findings[0].message).toContain(
      "could not be checked: the test was stopped (SIGKILL).",
    );
    expect(thrown.findings[0].message).toContain(
      "could not be checked: the test could not run: ENOENT.",
    );
  });

  test("no key and no passphrase is ever shown, whatever the test said", () => {
    const said = `${SECRETS.join(" ")}\n`;

    for (const status of [0, 1, 2]) {
      const checked = checkWith(S3, {
        status: status,
        stdout: said,
        stderr: said,
      });

      for (const secret of SECRETS) {
        expect(JSON.stringify(checked.findings)).not.toContain(secret);
      }
    }

    expect(SECRET_SETTINGS).toEqual([
      "BACKUP_OFFSITE_ACCESS_KEY_ID",
      "BACKUP_OFFSITE_SECRET_ACCESS_KEY",
      "BACKUP_OFFSITE_PASSPHRASE",
    ]);
    expect(
      hidden("a offsite/secret+key b", {
        BACKUP_OFFSITE_SECRET_ACCESS_KEY: "offsite/secret+key",
      }),
    ).toBe("a [hidden] b");
    expect(hidden("nothing to hide", {})).toBe("nothing to hide");
  });

  test("the test has time to pull rclone's image the first time", () => {
    expect(TEST_TIMEOUT_MS).toBeGreaterThanOrEqual(2 * 60 * 1000);
  });
});
