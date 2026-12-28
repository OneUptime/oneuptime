"use strict";

/*
 * `npm run doctor` reads OneUptime's log in either LOG_FORMAT (#12829).
 * With LOG_FORMAT=json each line the app prints is a JSON object: the
 * doctor shows it as the text format prints it - time, level, reference
 * and message - and finds what it looks for in those, never in a key: an
 * "error.class" key is not an error. A text line, and every line of the
 * databases' and the ingress's own logs, reads as it always did.
 */

const { logLinesOf, recentErrorsOf } = require("../../Scripts/Install/Doctor");
const { readableLogLine } = require("../../Scripts/Install/LogLineText");
const {
  migrationInProgressOf,
} = require("../../Scripts/Install/MigrationProgress");

// What the server prints of a request that failed, in both formats: its own tests hold it to
// this file (rust/crates/ou-runtime/src/log_lines.rs).
const PRINTED = require("../../rust/crates/ou-runtime/tests/fixtures/printed_lines.json");

const TIME = "2026-12-04T03:12:09.120Z";

const jsonLine = (record) => {
  return JSON.stringify(Object.assign({ time: TIME }, record));
};

describe("readableLogLine", () => {
  test("a JSON line reads as the text format prints it", () => {
    expect(
      readableLogLine(
        jsonLine({
          level: "ERROR",
          service: "api",
          message: "Queue job failed: connection refused",
          reference: "1a2b3c4d",
          requestId: "1a2b3c4d-5e6f-4a1b-8c2d-3e4f5a6b7c8d",
          "error.class": "code-fault",
        }),
      ),
    ).toBe(`${TIME} ERROR [ref 1a2b3c4d] Queue job failed: connection refused`);
    expect(
      readableLogLine(jsonLine({ level: "INFO", message: "Server started" })),
    ).toBe(`${TIME} INFO Server started`);
  });

  test("a JSON line the server prints reads as the text line it prints", () => {
    expect(
      PRINTED.json.map((line) => {
        return readableLogLine(line);
      }),
    ).toEqual(PRINTED.text);
  });

  test("any other line is returned as it is", () => {
    for (const line of [
      `${TIME} INFO [ref 1a2b3c4d] Listing monitors`,
      "2026-12-04 03:12:09.120 UTC [27] LOG:  checkpoint starting: time",
      "{not json",
      '{"level":"INFO"}',
      '["a","b"]',
      "",
    ]) {
      expect(readableLogLine(line)).toBe(line);
    }
  });
});

describe("the doctor, with LOG_FORMAT=json", () => {
  test("a finding shows a service's last lines as text, and the migration in progress is still found", () => {
    const output = [
      `app-1  | ${jsonLine({ level: "INFO", service: "api", message: "Applying schema migration AddFooIndex1809230000000 (3 of 12)." })}`,
      `app-1  | ${jsonLine({ level: "INFO", service: "api", message: "Still applying schema migration AddFooIndex1809230000000 (3 of 12), 4m30s so far: running, not waiting for a lock." })}`,
    ].join("\n");

    const lines = logLinesOf(output, 12);

    expect(lines).toEqual([
      `${TIME} INFO Applying schema migration AddFooIndex1809230000000 (3 of 12).`,
      `${TIME} INFO Still applying schema migration AddFooIndex1809230000000 (3 of 12), 4m30s so far: running, not waiting for a lock.`,
    ]);
    expect(migrationInProgressOf(lines)).toEqual({
      kind: "schema",
      name: "AddFooIndex1809230000000",
      place: " (3 of 12)",
      waitsForLock: false,
    });
  });

  test("the recent errors are read in a line's level and message, never in its keys", () => {
    // As `docker compose logs --timestamps` prints them: Docker's time first.
    const stamp = "2026-12-04T03:12:09.120456789Z";
    const output = [
      `app-1  | ${stamp} ${jsonLine({ level: "ERROR", message: "Queue job failed", "error.class": "code-fault" })}`,
      `app-1  | ${stamp} ${jsonLine({ level: "INFO", message: "Listed 3 monitors", "error.class": "user-error" })}`,
      `app-1  | ${stamp} ${jsonLine({ level: "WARN", message: "Monitor ping failed: 503", "error.class": "user-error" })}`,
      `worker-1  | ${stamp} ${TIME} ERROR [ref 1a2b3c4d] Workflow run failed: boom`,
      `worker-1  | ${stamp} ${TIME} INFO Server started`,
    ].join("\n");

    expect(recentErrorsOf(output)).toEqual([
      {
        service: "app",
        lines: [
          `${TIME} ERROR Queue job failed`,
          `${TIME} WARN Monitor ping failed: 503`,
        ],
      },
      {
        service: "worker",
        lines: [`${TIME} ERROR [ref 1a2b3c4d] Workflow run failed: boom`],
      },
    ]);
  });
});
