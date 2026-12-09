"use strict";

/**
 * `npm run doctor -- --report` tells OneUptime Health what it saw on this
 * server (Scripts/Install/HostChecksReport.js, #12820), so the failures only
 * the host sees - a container restarting, the disk, the certificate - reach
 * the Admin Dashboard and the master admins.
 *
 * Its rules, each tested here:
 *   - of the doctor's --json report it sends the doctor's own findings to
 *     fix or worth a look, never their details (log lines), never what the
 *     server said of itself, never where it ran;
 *   - with how often it runs, or null for a run by hand; and when
 *     DOCTOR_SCHEDULE is turned off, that it was;
 *   - it asks the ingress on this server (ONEUPTIME_HTTP_PORT, or 7848
 *     while the ingress takes the PROXY protocol), never HOST,
 *     under the name localhost, with the cluster key from config.env in the
 *     clusterkey header, URI-encoded - and with no key of its own it asks
 *     nothing;
 *   - an older server (404), a key it refuses, a server that is down: each
 *     said in one line, with its fix.
 */

const {
  EVERY_MINUTES,
  HOST_CHECKS_PATH,
  HOST_CHECKS_TOOL,
  awaitsHostReports,
  describeAnswer,
  everyMinutesOf,
  hostChecksBodyOf,
  sendHostChecks,
  stoppedBodyOf,
} = require("../../Scripts/Install/HostChecksReport");
const { doctorReportOf } = require("../../Scripts/Install/DoctorReport");
const { finding } = require("../../Scripts/Install/DoctorFinding");

const SECRET = "Ab+c/d=e@f&g%h-" + "a".repeat(40);

// A report as `npm run doctor -- --json` prints it, of a run that saw a container restart.
const reportOf = () => {
  return doctorReportOf({
    tool: "npm-run-doctor",
    checkedAt: new Date("2026-12-06T08:00:00.000Z"),
    target: {
      kind: "docker-compose",
      folder: "/opt/oneuptime",
      host: "oneuptime.example.com",
    },
    findings: [
      finding(
        { id: "container-restarting", component: "app" },
        "fix",
        "The app service restarted 6 times in the last hour.",
        "Run npm run logs --services=app to see why it stops.",
        ["Error: connect ECONNREFUSED 10.0.0.4:5432"],
      ),
      finding(
        "disk-low",
        "warn",
        "Docker's disk has 4 GB free.",
        "Free some space.",
      ),
      finding("docker-running", "ok", "Docker runs."),
      finding("products-switched-off", "note", "Products: 9 of 12 on."),
      Object.assign(
        finding("postgres-down", "fix", "PostgreSQL does not answer.", null),
        { source: "server", sentence: "PostgreSQL does not answer." },
      ),
    ],
    answer: null,
    summary: "1 thing to fix, and 1 worth a look.",
    exitCode: 1,
  });
};

describe("how often it runs", () => {
  test("5m, 10m, 15m, 30m or 1h, as DOCTOR_SCHEDULE and --every say it", () => {
    expect(EVERY_MINUTES).toEqual({
      "5m": 5,
      "10m": 10,
      "15m": 15,
      "30m": 30,
      "1h": 60,
    });
    expect(everyMinutesOf(" 15M ")).toBe(15);
    expect(everyMinutesOf("1h")).toBe(60);

    for (const value of ["", "15", "2m", "60m", "daily", null, undefined]) {
      expect(everyMinutesOf(value)).toBe(null);
    }
  });
});

describe("what the server is sent", () => {
  test("the doctor's own findings to fix or worth a look, without their details, and no target but its kind", () => {
    const body = hostChecksBodyOf(reportOf(), 15);

    expect(body.everyMinutes).toBe(15);
    expect(body.report.tool).toBe("npm-run-doctor");
    expect(body.report.schemaVersion).toBe(1);
    expect(body.report.checkedAt).toBe("2026-12-06T08:00:00.000Z");
    expect(body.report.target).toEqual({
      kind: "docker-compose",
      context: null,
      namespace: null,
      release: null,
      folder: null,
      host: null,
    });
    expect(body.report.findings).toEqual([
      {
        id: "container-restarting",
        level: "fix",
        source: "host",
        component: "app",
        title: "The app service restarted 6 times in the last hour.",
        fix: "Run npm run logs --services=app to see why it stops.",
        details: [],
      },
      {
        id: "disk-low",
        level: "warn",
        source: "host",
        component: null,
        title: "Docker's disk has 4 GB free.",
        fix: "Free some space.",
        details: [],
      },
    ]);
    expect(body.report.exitCode).toBe(1);

    const sent = JSON.stringify(body);

    expect(sent).not.toContain("ECONNREFUSED");
    expect(sent).not.toContain("/opt/oneuptime");
    expect(sent).not.toContain("oneuptime.example.com");
    // What the server said of itself, it says itself.
    expect(sent).not.toContain("PostgreSQL does not answer");
  });

  test("a run by hand says no schedule", () => {
    expect(hostChecksBodyOf(reportOf(), null).everyMinutes).toBe(null);
    expect(hostChecksBodyOf(reportOf(), undefined).everyMinutes).toBe(null);
  });

  test("a schedule turned off says so, and nothing else", () => {
    expect(stoppedBodyOf()).toEqual({ stopped: true, tool: HOST_CHECKS_TOOL });
    expect(HOST_CHECKS_TOOL).toBe("npm-run-doctor");
  });
});

describe("whether the server has this server's reports", () => {
  test("a line of the answer's hostChecks is the host's", () => {
    expect(
      awaitsHostReports({
        hostChecks: [
          { source: "cluster", receivedAt: "2026-12-06T08:00:00.000Z" },
          { source: "host", receivedAt: "2026-12-06T08:00:00.000Z" },
        ],
      }),
    ).toBe(true);
  });

  test("none, the cluster's alone, an older server's answer, or no answer", () => {
    for (const answer of [
      { hostChecks: [] },
      { hostChecks: [{ source: "cluster" }] },
      { hostChecks: [null] },
      { findings: [] },
      null,
      undefined,
    ]) {
      expect(awaitsHostReports(answer)).toBe(false);
    }
  });
});

describe("what the answer means", () => {
  const URL = "http://localhost:8080";

  test("200: told", () => {
    expect(describeAnswer({ status: 200, json: {} }, URL)).toEqual({
      told: true,
      message: null,
      fix: null,
    });
  });

  test("no answer: OneUptime is down, and the next run tells it", () => {
    expect(describeAnswer({ error: "ECONNREFUSED" }, URL)).toEqual({
      told: false,
      message:
        "OneUptime did not answer at http://localhost:8080 (ECONNREFUSED), so OneUptime Health was not told what this run found.",
      fix: "Start it with npm start: the next run tells it.",
    });
    expect(describeAnswer(null, URL).message).toContain("(no answer)");
  });

  test("404: an older OneUptime, to update", () => {
    expect(describeAnswer({ status: 404 }, URL).fix).toBe(
      "Update it with npm run update: the next run tells it.",
    );
  });

  test("400 or 401: the key, to check", () => {
    for (const status of [400, 401]) {
      expect(describeAnswer({ status: status }, URL)).toEqual({
        told: false,
        message: `OneUptime did not take the report (HTTP ${status}), so OneUptime Health was not told what this run found.`,
        fix: "Check that ONEUPTIME_SECRET in config.env is the key OneUptime runs with: run npm start.",
      });
    }
  });

  test("500: the doctor says why", () => {
    expect(describeAnswer({ status: 500 }, URL).fix).toBe(
      "Run npm run doctor to see why.",
    );
  });
});

describe("whom it asks, and with what", () => {
  const requestThat = (answer) => {
    const asked = [];

    return {
      asked: asked,
      request: (url, options) => {
        asked.push({ url: url, options: options });
        return Promise.resolve(answer || { status: 200, json: {} });
      },
    };
  };

  test("the ingress on this server, under localhost, with the key URI-encoded, a POST with the body", async () => {
    const fake = requestThat();
    const body = hostChecksBodyOf(reportOf(), 15);
    const told = await sendHostChecks({
      settings: new Map([
        ["ONEUPTIME_SECRET", SECRET],
        ["ONEUPTIME_HTTP_PORT", "127.0.0.1:8080"],
        ["HOST", "oneuptime.example.com"],
      ]),
      body: body,
      request: fake.request,
    });

    expect(told).toEqual({ told: true, message: null, fix: null });
    expect(fake.asked).toEqual([
      {
        url: `http://127.0.0.1:8080${HOST_CHECKS_PATH}`,
        options: {
          method: "POST",
          headers: {
            Host: "localhost:8080",
            clusterkey: encodeURIComponent(SECRET),
          },
          body: body,
        },
      },
    ]);
    expect(HOST_CHECKS_PATH).toBe("/api/admin/health/host-checks");
  });

  test("port 80 when config.env does not say", async () => {
    const fake = requestThat();

    await sendHostChecks({
      settings: new Map([["ONEUPTIME_SECRET", SECRET]]),
      body: stoppedBodyOf(),
      request: fake.request,
    });

    expect(fake.asked[0].url).toBe(`http://localhost${HOST_CHECKS_PATH}`);
  });

  // The ingress takes only the PROXY protocol where ONEUPTIME_HTTP_PORT publishes it then (#12980).
  test("at 127.0.0.1:7848 while the ingress takes the PROXY protocol, as the doctor asks", async () => {
    const fake = requestThat();

    await sendHostChecks({
      settings: new Map([
        ["ONEUPTIME_SECRET", SECRET],
        ["ONEUPTIME_HTTP_PORT", "8080"],
        ["INGRESS_PROXY_PROTOCOL", "true"],
      ]),
      body: stoppedBodyOf(),
      request: fake.request,
    });

    expect(fake.asked.length).toBe(1);
    expect(fake.asked[0].url).toBe(`http://127.0.0.1:7848${HOST_CHECKS_PATH}`);
    expect(fake.asked[0].options.headers.Host).toBe("localhost:7848");
  });

  test("no key of its own - empty, or still the placeholder - asks nothing, and says so", async () => {
    for (const secret of ["", "please-change-this-to-random-value"]) {
      const fake = requestThat();
      const told = await sendHostChecks({
        settings: new Map([["ONEUPTIME_SECRET", secret]]),
        body: stoppedBodyOf(),
        request: fake.request,
      });

      expect(fake.asked).toEqual([]);
      expect(told).toEqual({
        told: false,
        message:
          "config.env has no ONEUPTIME_SECRET of its own, so OneUptime Health was not told what this run found.",
        fix: "Run npm start: it sets one.",
      });
    }
  });

  test("what the server answered is said", async () => {
    const fake = requestThat({ status: 404 });
    const told = await sendHostChecks({
      settings: new Map([["ONEUPTIME_SECRET", SECRET]]),
      body: stoppedBodyOf(),
      request: fake.request,
    });

    expect(told.told).toBe(false);
    expect(told.message).toBe(
      "This OneUptime does not take the doctor's reports yet, so OneUptime Health does not show what this server sees.",
    );
  });
});
