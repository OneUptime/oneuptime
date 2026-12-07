"use strict";

/**
 * HelmChart/Public/diagnose.sh counts the error lines a OneUptime pod
 * repeats in its log (check_logs): the same line many times is one pattern,
 * shown once with how often it came. Since #12829 every line starts with its
 * time and, inside a request, the request's reference (LOG_FORMAT=text), or
 * is a JSON object holding both (LOG_FORMAT=json), so no two lines are the
 * same: each would be a pattern of its own, and a JSON line would match
 * "error" by its error.class key alone. check_logs reads each line without
 * them (strip_log_prefix): its level and its message.
 *
 * The script's functions are sourced (DIAGNOSE_SOURCE_ONLY=1) with a fake
 * kubectl that prints a log. Nothing reaches a cluster.
 */

const fs = require("fs");
const os = require("os");
const path = require("path");
const { spawnSync } = require("child_process");

const REPO_ROOT = path.resolve(__dirname, "../..");
const DIAGNOSE = path.join(REPO_ROOT, "HelmChart/Public/diagnose.sh");

const hasBash = spawnSync("bash", ["--version"]).status === 0;
const describeWithBash = hasBash ? describe : describe.skip;

/*
 * Runs `command` in a shell that sourced diagnose.sh, with `log` as every
 * pod's log and in $LOG_FILE, and returns what it printed.
 */
const runShell = (command, log) => {
  const directory = fs.mkdtempSync(path.join(os.tmpdir(), "diagnose-logs-"));
  const logFile = path.join(directory, "pod.log");
  fs.writeFileSync(logFile, `${log}\n`);

  try {
    const script = [
      `DIAGNOSE_SOURCE_ONLY=1 source "${DIAGNOSE}" --no-color --output /dev/null`,
      // Not the "Report saved to" line the script ends with.
      "trap - EXIT",
      "NAMESPACE=oneuptime",
      "RELEASE=oneuptime",
      `LOG_FILE="${logFile}"`,
      'kc() { cat "$LOG_FILE"; }',
      // OneUptime's pods, as read_oneuptime_pods reads them: one, the app's
      // (check_logs reads a pod of each component, #12811).
      "ONEUPTIME_PODS_READ=yes",
      'ONEUPTIME_POD_LINES="P|oneuptime-app-abc|Running|node-1|True|app|"',
      command,
    ].join("\n");
    const result = spawnSync("bash", ["--norc", "-c", script], {
      cwd: directory,
      encoding: "utf8",
    });

    return result.stdout;
  } finally {
    fs.rmSync(directory, { recursive: true, force: true });
  }
};

const TEXT_LOG = [
  "2026-12-04T03:12:09.120Z ERROR [ref 1a2b3c4d] Queue job failed: connect ECONNREFUSED 10.0.0.5:5432",
  "2026-12-04T03:12:10.381Z ERROR [ref 5e6f7a8b] Queue job failed: connect ECONNREFUSED 10.0.0.5:5432",
  "2026-12-04T03:12:11.002Z ERROR Queue job failed: connect ECONNREFUSED 10.0.0.5:5432",
  "2026-12-04T03:12:12.500Z INFO Server started on port 3002",
].join("\n");

// A line as LOG_FORMAT=json prints it: time, level, service, message, then the rest.
const jsonLine = (record) => {
  const { time, level, message, ...rest } = record;

  return JSON.stringify(
    Object.assign({ time, level, service: "api", message }, rest),
  );
};

const JSON_LOG = [
  jsonLine({
    time: "2026-12-04T03:12:09.120Z",
    level: "ERROR",
    message: "Queue job failed: connect ECONNREFUSED 10.0.0.5:5432",
    reference: "1a2b3c4d",
    "error.class": "code-fault",
  }),
  jsonLine({
    time: "2026-12-04T03:12:10.381Z",
    level: "ERROR",
    message: "Queue job failed: connect ECONNREFUSED 10.0.0.5:5432",
    reference: "5e6f7a8b",
    "error.class": "code-fault",
  }),
  jsonLine({
    time: "2026-12-04T03:12:12.500Z",
    level: "WARN",
    message: 'Monitor ping returned 503: "Service Unavailable"',
    "error.class": "user-error",
  }),
].join("\n");

const FINDINGS = 'for f in "${FINDINGS[@]}"; do echo "FINDING $f"; done';

describeWithBash("diagnose.sh reads OneUptime's log lines in either LOG_FORMAT", () => {
  test("strip_log_prefix keeps a text line's level and message, without its time or reference", () => {
    expect(runShell('strip_log_prefix < "$LOG_FILE"', TEXT_LOG)).toBe(
      [
        "ERROR Queue job failed: connect ECONNREFUSED 10.0.0.5:5432",
        "ERROR Queue job failed: connect ECONNREFUSED 10.0.0.5:5432",
        "ERROR Queue job failed: connect ECONNREFUSED 10.0.0.5:5432",
        "INFO Server started on port 3002",
        "",
      ].join("\n"),
    );
  });

  test("strip_log_prefix keeps a JSON line's level and message, and nothing else", () => {
    expect(runShell('strip_log_prefix < "$LOG_FILE"', JSON_LOG)).toBe(
      [
        "ERROR Queue job failed: connect ECONNREFUSED 10.0.0.5:5432",
        "ERROR Queue job failed: connect ECONNREFUSED 10.0.0.5:5432",
        'WARN Monitor ping returned 503: \\"Service Unavailable\\"',
        "",
      ].join("\n"),
    );
  });

  test("any other line is as it was", () => {
    const other = [
      '10.0.0.1 - - [04/Dec/2026:03:12:09 +0000] "GET / HTTP/1.1" 502 0',
      "2026-12-04 03:12:09.120 UTC [27] LOG:  checkpoint starting: time",
      '{"msg":"a JSON line of another program","level":"error"}',
      "Queue job failed: a line printed before #12829",
    ].join("\n");

    expect(runShell('strip_log_prefix < "$LOG_FILE"', other)).toBe(
      `${other}\n`,
    );
  });

  test("check_logs counts the same error, logged at different times and in different requests, as one pattern", () => {
    const text = runShell(`check_logs\n${FINDINGS}`, TEXT_LOG);
    const json = runShell(`check_logs\n${FINDINGS}`, JSON_LOG);

    expect(text).toMatch(
      /^\s+3 ERROR Queue job failed: connect ECONNREFUSED 10\.0\.0\.5:5432$/m,
    );
    expect(json).toMatch(
      /^\s+2 ERROR Queue job failed: connect ECONNREFUSED 10\.0\.0\.5:5432$/m,
    );

    for (const output of [text, json]) {
      expect(output).toContain("Connection refused errors in app logs");
    }

    // A tenant's refusal is not an error by its error.class key alone.
    expect(json).not.toContain("Monitor ping");
  });
});
