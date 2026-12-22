"use strict";

/*
 * What `npm run doctor -- --logs` reads of every service's log
 * (Scripts/Install/DoctorLogs.js, #12824): each error with its time, in a
 * window of time --since names, or the lines that name the reference an
 * error message gave (--reference), read a line at a time.
 *
 * The doctor's whole run with --logs is tested in Doctor.test.js; this
 * holds each piece to what it says, and runs the line reader against real
 * child processes.
 */

const {
  DEFAULT_SINCE,
  DEFAULT_REFERENCE_SINCE,
  ERRORS_PER_SERVICE,
  LINES_AFTER_REFERENCE,
  LINES_READ_BEFORE_REFERENCE,
  REFERENCE_PLACES_SHOWN,
  composeLogLineOf,
  timeWordsOf,
  shownLineOf,
  sinceOf,
  windowWordsOf,
  referenceOf,
  logSearchOf,
  defaultStreamCommand,
  streamOverRunCommand,
} = require("../../Scripts/Install/DoctorLogs");

const ERROR_LINE = /\b(error|fatal|exception|panic|failed|unhandled)\b/i;
const FRAME = /^\s+at\s/;

const searchFor = (reference, extra) => {
  return logSearchOf(
    Object.assign(
      {
        reference: reference,
        isErrorLine: (text) => {
          return ERROR_LINE.test(text) && !FRAME.test(text);
        },
        isFrame: (text) => {
          return FRAME.test(text);
        },
      },
      extra || {},
    ),
  );
};

const read = (search, lines) => {
  for (const line of lines) {
    search.add(line);
  }

  return search;
};

// A place's lines as text: those before it, then those from the first that names it.
const textsOf = (place) => {
  return {
    service: place.service,
    before: place.before.map((entry) => {
      return entry.text;
    }),
    lines: place.lines.map((entry) => {
      return entry.text;
    }),
  };
};

describe("a line of docker compose logs", () => {
  test("its container, its service, the time Docker gave it and its text", () => {
    expect(
      composeLogLineOf(
        "app-1      | 2026-12-04T10:00:00.123456789Z Server started  ",
      ),
    ).toEqual({
      container: "app-1",
      service: "app",
      time: "2026-12-04T10:00:00.123456789Z",
      text: "Server started",
    });
    expect(composeLogLineOf("probe-1-1  | Probe registered\r")).toEqual({
      container: "probe-1-1",
      service: "probe-1",
      time: null,
      text: "Probe registered",
    });
  });

  test("a line that is no container's is none", () => {
    for (const line of [
      "",
      "WARN[0000] The variable is not set",
      ` | ${"x".repeat(10)}`,
      `${"x".repeat(70)} | late bar`,
    ]) {
      expect(composeLogLineOf(line)).toBe(null);
    }
  });

  test("Docker's time reads as a person reads it", () => {
    expect(timeWordsOf("2026-12-04T10:00:00.123456789Z")).toBe(
      "2026-12-04 10:00:00 UTC",
    );
    expect(timeWordsOf("2026-12-04T10:00:00+01:00")).toBe(
      "2026-12-04 10:00:00 +01:00",
    );
    expect(timeWordsOf("yesterday")).toBe("yesterday");
  });

  test("a line is shown with Docker's time, unless it starts with a time of its own", () => {
    const at = (text) => {
      return shownLineOf({ time: "2026-12-04T10:00:00.5Z", text: text });
    };

    expect(at("Error: boom")).toBe("2026-12-04 10:00:00 UTC  Error: boom");
    // OneUptime's own, PostgreSQL's, nginx's and ClickHouse's times.
    for (const text of [
      "2026-12-04T10:00:00.120Z ERROR [ref 1a2b3c4d] Workflow run failed",
      '2026-12-04 10:00:00.120 UTC [27] ERROR:  relation "x" does not exist',
      "2026/12/04 10:00:00 [error] 12#12: *1 connect() failed",
      "2026.12.04 10:00:00.120456 [ 1 ] {} <Error> Application: boom",
    ]) {
      expect(at(text)).toBe(text);
    }
    expect(shownLineOf({ time: null, text: "Error: boom" })).toBe(
      "Error: boom",
    );
  });
});

describe("--since", () => {
  test.each([
    ["1h", "1h"],
    [" 90m ", "90m"],
    ["1h30m", "1h30m"],
    ["1.5h", "1.5h"],
    ["2d", "48h"],
    ["1d", "24h"],
    ["2026-12-01", "2026-12-01"],
    ["2026-12-01T08:30", "2026-12-01T08:30"],
    ["2026-12-01 08:30:00", "2026-12-01T08:30:00"],
    ["2026-12-01T08:30:00Z", "2026-12-01T08:30:00Z"],
    ["2026-12-01T08:30:00.5+01:00", "2026-12-01T08:30:00.5+01:00"],
    ["1764835200", "1764835200"],
  ])("%s is read from as %s", (given, since) => {
    expect(sinceOf(given)).toBe(since);
  });

  test.each([
    "",
    "yesterday",
    "0",
    "0h",
    "0d",
    "1w",
    "h",
    "-1h",
    "2026-13",
    "12/01/2026",
    "1h; rm -rf /",
  ])("%j is no time to read from", (given) => {
    expect(sinceOf(given)).toBe(null);
  });

  test("its window, in words", () => {
    expect(windowWordsOf(DEFAULT_SINCE)).toBe("in the last hour");
    expect(windowWordsOf(DEFAULT_REFERENCE_SINCE)).toBe("in the last 24 hours");
    expect(windowWordsOf("6h")).toBe("in the last 6 hours");
    expect(windowWordsOf("48h")).toBe("in the last 2 days");
    expect(windowWordsOf("30h")).toBe("in the last 30 hours");
    expect(windowWordsOf("1m")).toBe("in the last minute");
    expect(windowWordsOf("90m")).toBe("in the last 90 minutes");
    expect(windowWordsOf("45s")).toBe("in the last 45 seconds");
    expect(windowWordsOf("1h30m")).toBe("in the last 1h30m");
    expect(windowWordsOf("2026-12-01")).toBe("since 2026-12-01");
    expect(windowWordsOf("1764835200")).toBe("since 1764835200");
  });
});

describe("--reference", () => {
  test("an error message's reference, or a request's whole id, in lower case", () => {
    expect(referenceOf("1a2b3c4d")).toBe("1a2b3c4d");
    expect(referenceOf(" 1A2B3C4D ")).toBe("1a2b3c4d");
    expect(referenceOf("abc123")).toBe("abc123");
    expect(referenceOf("1a2b3c4d-5e6f-4a1b-8c2d-3e4f5a6b7c8d")).toBe(
      "1a2b3c4d-5e6f-4a1b-8c2d-3e4f5a6b7c8d",
    );
  });

  test("anything else is none", () => {
    for (const given of [
      "",
      "abc",
      "1a2b 3c4d",
      "1a2b3c4d.",
      "$(id)",
      "x".repeat(65),
    ]) {
      expect(referenceOf(given)).toBe(null);
    }
  });
});

describe("the errors of each service", () => {
  test("each line that reports an error, the last few of each service, with its time; a stack frame is none", () => {
    const search = read(searchFor(null), [
      "app-1  | 2026-12-04T10:00:00Z Server started",
      "app-1  | 2026-12-04T10:00:01Z Error: connect ECONNREFUSED 10.0.0.2:5432",
      "app-1  | 2026-12-04T10:00:01Z     at Object.error (/usr/src/app/node_modules/x/error.js:10:5)",
      "ingress-1  | 2026-12-04T10:00:02Z 2026/12/04 10:00:02 [error] upstream timed out",
      "probe-1-1  | 2026-12-04T10:00:03Z Probe registered",
    ]);

    expect(search.errors()).toEqual([
      {
        service: "app",
        lines: [
          {
            container: "app-1",
            service: "app",
            time: "2026-12-04T10:00:01Z",
            text: "Error: connect ECONNREFUSED 10.0.0.2:5432",
          },
        ],
      },
      {
        service: "ingress",
        lines: [
          {
            container: "ingress-1",
            service: "ingress",
            time: "2026-12-04T10:00:02Z",
            text: "2026/12/04 10:00:02 [error] upstream timed out",
          },
        ],
      },
    ]);
  });

  test(`at most ${ERRORS_PER_SERVICE} a service, its last`, () => {
    const search = read(
      searchFor(null),
      Array.from({ length: 9 }, (_value, index) => {
        return `app-1  | Error number ${index}`;
      }),
    );

    expect(
      search.errors()[0].lines.map((entry) => {
        return entry.text;
      }),
    ).toEqual([
      "Error number 4",
      "Error number 5",
      "Error number 6",
      "Error number 7",
      "Error number 8",
    ]);
  });

  test("what a line reads as is what is looked in and shown (textOf)", () => {
    const search = read(
      searchFor(null, {
        textOf: (text) => {
          return text.startsWith("{") ? JSON.parse(text).message : text;
        },
      }),
      [
        'app-1  | {"message":"Listed 3 monitors","error.class":"user-error"}',
        'app-1  | {"message":"Queue job failed"}',
      ],
    );

    expect(
      search.errors()[0].lines.map((entry) => {
        return entry.text;
      }),
    ).toEqual(["Queue job failed"]);
  });
});

describe("the places that name a reference", () => {
  const UNEXPLAINED =
    "Unexplained error, reference 1a2b3c4d: GET /api/monitor failed with the error logged before this line, and its answer says only that the server ran into a problem.";

  test("the lines its container logged before, the line that names it, and the few after", () => {
    const search = read(searchFor("1a2b3c4d"), [
      "app-1  | 2026-12-04T10:00:00Z GET /api/project 200",
      "app-1  | 2026-12-04T10:00:01Z Error: connect ECONNREFUSED 10.0.0.2:5432",
      "app-1  | 2026-12-04T10:00:01Z     at TCPConnectWrap.afterConnect (node:net:1595:16)",
      "worker-1  | 2026-12-04T10:00:01Z Job ran",
      `app-1  | 2026-12-04T10:00:01Z ${UNEXPLAINED}`,
      "app-1  | 2026-12-04T10:00:02Z GET /api/monitor 200",
      "worker-1  | 2026-12-04T10:00:02Z Job ran again",
      "app-1  | 2026-12-04T10:00:03Z GET /api/alert 200",
      "app-1  | 2026-12-04T10:00:04Z GET /api/incident 200",
    ]);

    expect(search.places().map(textsOf)).toEqual([
      {
        service: "app",
        before: [
          "GET /api/project 200",
          "Error: connect ECONNREFUSED 10.0.0.2:5432",
          "    at TCPConnectWrap.afterConnect (node:net:1595:16)",
        ],
        lines: [UNEXPLAINED, "GET /api/monitor 200", "GET /api/alert 200"],
      },
    ]);
    expect(search.places()[0].lines[0].time).toBe("2026-12-04T10:00:01Z");
    expect(LINES_AFTER_REFERENCE).toBe(2);
    expect(search.found()).toBe(1);
    expect(search.shown()).toBe(1);
  });

  test(`it keeps the last ${LINES_READ_BEFORE_REFERENCE} lines before it, however long the log`, () => {
    const lines = Array.from({ length: 5000 }, (_value, index) => {
      return `app-1  | Line ${index}`;
    }).concat([`app-1  | ${UNEXPLAINED}`]);
    const search = read(searchFor("1a2b3c4d"), lines);
    const before = search.places()[0].before;

    expect(before.length).toBe(LINES_READ_BEFORE_REFERENCE);
    expect(before[before.length - 1].text).toBe("Line 4999");
  });

  test("a stack trace after a line that names it is kept whole, and does not count as a line after", () => {
    const frames = Array.from({ length: 8 }, (_value, index) => {
      return `app-1  |     at frame${index} (/usr/src/app/Index.js:${index}:5)`;
    });
    const search = read(
      searchFor("1a2b3c4d"),
      [
        "app-1  | 2026-12-04T10:00:01.120Z ERROR [ref 1a2b3c4d] Error: boom",
      ].concat(frames, [
        `app-1  | ${UNEXPLAINED}`,
        "app-1  | next",
        "app-1  | and next",
        "app-1  | not shown",
      ]),
    );

    expect(search.places().length).toBe(1);
    expect(search.places()[0].lines.length).toBe(1 + 8 + 1 + 2);
    expect(search.found()).toBe(2);
    expect(search.shown()).toBe(2);
  });

  test("a later place shows none of the lines an earlier one did", () => {
    const search = read(searchFor("1a2b3c4d"), [
      "app-1  | a",
      "app-1  | named 1a2b3c4d first",
      "app-1  | b",
      "app-1  | c",
      "app-1  | d",
      "app-1  | named 1a2b3c4d again",
    ]);

    expect(search.places().map(textsOf)).toEqual([
      {
        service: "app",
        before: ["a"],
        lines: ["named 1a2b3c4d first", "b", "c"],
      },
      { service: "app", before: ["d"], lines: ["named 1a2b3c4d again"] },
    ]);
  });

  test("each container's lines are its own: another's between them are not shown", () => {
    const search = read(searchFor("1a2b3c4d"), [
      "app-1  | app before",
      "app-2  | the other app before",
      "worker-1  | worker before",
      "app-1  | named 1a2b3c4d",
      "app-2  | the other app after",
      "app-1  | app after",
    ]);

    expect(search.places().map(textsOf)).toEqual([
      {
        service: "app",
        before: ["app before"],
        lines: ["named 1a2b3c4d", "app after"],
      },
    ]);
  });

  test("it is found in a line's every word, a JSON line's keys too, in any case", () => {
    const search = read(
      searchFor("1a2b3c4d", {
        textOf: (text) => {
          return text.startsWith("{") ? JSON.parse(text).message : text;
        },
      }),
      [
        'app-1  | {"message":"Listing monitors","requestId":"1A2B3C4D-5e6f-4a1b-8c2d-3e4f5a6b7c8d"}',
      ],
    );

    expect(search.places().map(textsOf)).toEqual([
      { service: "app", before: [], lines: ["Listing monitors"] },
    ]);
  });

  test(`at most ${REFERENCE_PLACES_SHOWN} places are kept; the lines of the rest are counted`, () => {
    const lines = [];

    for (let index = 0; index < 14; index += 1) {
      lines.push(
        `app-1  | named 1a2b3c4d, ${index}`,
        "app-1  | x",
        "app-1  | y",
        "app-1  | z",
      );
    }

    const search = read(searchFor("1a2b3c4d"), lines);

    expect(search.places().length).toBe(REFERENCE_PLACES_SHOWN);
    expect(search.found()).toBe(14);
    expect(search.shown()).toBe(REFERENCE_PLACES_SHOWN);
  });

  test("a log that never names it has no place", () => {
    const search = read(searchFor("1a2b3c4d"), [
      "app-1  | Error: boom",
      "app-1  | Unexplained error, reference 9f8e7d6c: failed",
    ]);

    expect(search.places()).toEqual([]);
    expect(search.found()).toBe(0);
    expect(search.errors()).toEqual([]);
  });
});

describe("reading a command's output a line at a time", () => {
  const node = process.execPath;

  test("each line as it comes, then its exit status and what it said on standard error", async () => {
    const lines = [];
    const result = await defaultStreamCommand(
      node,
      [
        "-e",
        "process.stdout.write('one\\ntwo\\r\\n'); process.stdout.write('three'); process.stderr.write('warned'); process.exitCode = 3;",
      ],
      { cwd: __dirname, env: process.env },
      (line) => {
        lines.push(line);
      },
    );

    expect(lines).toEqual(["one", "two", "three"]);
    expect(result).toEqual({ status: 3, stderr: "warned" });
  });

  test("a command that cannot run is an error, not an empty log", async () => {
    const result = await defaultStreamCommand(
      "oneuptime-doctor-no-such-command",
      [],
      { cwd: __dirname, env: process.env },
      () => {},
    );

    expect(result.error.code).toBe("ENOENT");
  });

  test("one that takes too long is stopped, after the lines it printed are read", async () => {
    const lines = [];
    const result = await defaultStreamCommand(
      node,
      ["-e", "console.log('first'); setTimeout(() => {}, 20000);"],
      { cwd: __dirname, env: process.env, timeout: 1500 },
      (line) => {
        lines.push(line);
      },
    );

    expect(lines).toEqual(["first"]);
    expect(result.error).toEqual({ code: "ETIMEDOUT" });
  });

  test("over a runCommand with spawnSync's signature, for the tests", async () => {
    const lines = [];
    const calls = [];
    const result = await streamOverRunCommand((command, args, options) => {
      calls.push([command, args, options]);
      return { status: 0, stdout: "a\n\nb\n", stderr: "" };
    })("docker", ["compose", "logs"], { cwd: "/x" }, (line) => {
      lines.push(line);
    });

    expect(lines).toEqual(["a", "b"]);
    expect(calls).toEqual([["docker", ["compose", "logs"], { cwd: "/x" }]]);
    expect(result.status).toBe(0);
  });
});
