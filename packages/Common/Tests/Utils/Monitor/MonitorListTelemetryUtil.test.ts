import BadDataException from "../../../Types/Exception/BadDataException";
import { JSONObject } from "../../../Types/JSON";
import {
  MAX_MONITORS_PER_LIST_TELEMETRY_READ,
  MonitorListTelemetryJSON,
  MonitorProbeTelemetryRow,
  MonitorRowTelemetry,
} from "../../../Types/Monitor/MonitorListTelemetry";
import ObjectID from "../../../Types/ObjectID";
import OneUptimeDate from "../../../Types/Date";
import MonitorListTelemetryUtil from "../../../Utils/Monitor/MonitorListTelemetryUtil";
import { describe, expect, test } from "@jest/globals";

/*
 * THE MONITOR LIST'S "LAST CHECKED" AND "RESPONSE TIME" (#11993, #12427).
 *
 * The server works the two values out now, from each step's monitoredAt and
 * responseTimeInMs alone (MonitorListTelemetryQuery), where the browser used
 * to from the probes' whole rows. Held here:
 *
 *   - getProbeTelemetry gives what the list's own reading gave (kept below,
 *     as it was before #12427), on rows of every shape;
 *   - a check cut down to those two fields - and a step whose check is not
 *     an object left out - gives the same values as the whole check;
 *   - what a request may ask, and what the answer looks like: 50 monitors
 *     in well under 10 KB, however large their checks' responses are.
 */

const T0: number = Date.parse("2026-12-03T10:00:00.000Z");

function at(offsetSeconds: number): Date {
  return new Date(T0 + offsetSeconds * 1000);
}

/*
 * The list's own reading of a probe-based monitor's rows, as it was in
 * MonitorListTelemetry.extractMonitorRowTelemetry before #12427, line for
 * line. The reference the moved code is held to.
 */
function listReadingBefore12427(
  rows: ReadonlyArray<MonitorProbeTelemetryRow>,
): MonitorRowTelemetry {
  const toValidDate: (value: unknown) => Date | null = (
    value: unknown,
  ): Date | null => {
    if (!value) {
      return null;
    }

    try {
      const parsed: Date = OneUptimeDate.fromString(
        value as string | JSONObject | Date,
      );

      return Number.isNaN(parsed.getTime()) ? null : parsed;
    } catch {
      return null;
    }
  };

  const toFiniteResponseTime: (value: unknown) => number | null = (
    value: unknown,
  ): number | null => {
    if (typeof value !== "number" || !Number.isFinite(value) || value < 0) {
      return null;
    }

    return value;
  };

  const enabledRows: Array<MonitorProbeTelemetryRow> = rows.filter(
    (row: MonitorProbeTelemetryRow): boolean => {
      return row.isEnabled !== false;
    },
  );
  const candidateRows: ReadonlyArray<MonitorProbeTelemetryRow> =
    enabledRows.length > 0 ? enabledRows : rows;

  let latestCheckedAt: Date | null = null;
  let latestResponseAtMs: number = -1;
  let latestResponseTimeInMs: number | null = null;

  for (const row of candidateRows) {
    const rowPingAt: Date | null = toValidDate(row.lastPingAt);

    if (
      rowPingAt &&
      (!latestCheckedAt || rowPingAt.getTime() > latestCheckedAt.getTime())
    ) {
      latestCheckedAt = rowPingAt;
    }

    const log: unknown = row.lastMonitoringLog;

    if (!log || typeof log !== "object") {
      continue;
    }

    for (const response of Object.values(log) as Array<
      JSONObject | undefined
    >) {
      if (!response || typeof response !== "object") {
        continue;
      }

      const stepAt: Date | null =
        toValidDate(response["monitoredAt"]) || rowPingAt;

      if (
        stepAt &&
        (!latestCheckedAt || stepAt.getTime() > latestCheckedAt.getTime())
      ) {
        latestCheckedAt = stepAt;
      }

      const responseMs: number | null = toFiniteResponseTime(
        response["responseTimeInMs"],
      );

      if (responseMs !== null) {
        const responseTimestamp: number = stepAt ? stepAt.getTime() : 0;

        if (
          latestResponseTimeInMs === null ||
          responseTimestamp >= latestResponseAtMs
        ) {
          latestResponseAtMs = responseTimestamp;
          latestResponseTimeInMs = responseMs;
        }
      }
    }
  }

  return {
    lastCheckedAt: latestCheckedAt,
    responseTimeInMs: latestResponseTimeInMs,
  };
}

/*
 * A row's log as MonitorListTelemetryQuery's SQL reads it: each step whose
 * check is an object, cut to its monitoredAt and responseTimeInMs, a field
 * it does not have read as null; no step at all when none is an object.
 */
function cutToTheTwoFields(log: unknown): unknown {
  if (!log || typeof log !== "object" || Array.isArray(log)) {
    return undefined;
  }

  const cut: JSONObject = {};
  let steps: number = 0;

  for (const [stepId, check] of Object.entries(log as JSONObject)) {
    if (!check || typeof check !== "object" || Array.isArray(check)) {
      continue;
    }

    cut[stepId] = {
      monitoredAt:
        (check as JSONObject)["monitoredAt"] === undefined
          ? null
          : (check as JSONObject)["monitoredAt"],
      responseTimeInMs:
        (check as JSONObject)["responseTimeInMs"] === undefined
          ? null
          : (check as JSONObject)["responseTimeInMs"],
    };
    steps++;
  }

  return steps > 0 ? cut : undefined;
}

// A check as a Website monitor's probe stores it: a page of HTML, its headers.
function websiteCheck(data: {
  monitoredAt?: unknown;
  responseTimeInMs?: unknown;
  bodyBytes?: number;
}): JSONObject {
  const check: JSONObject = {
    isOnline: true,
    responseCode: 200,
    responseHeaders: {
      "content-type": "text/html; charset=utf-8",
      "set-cookie": "session=abc123; HttpOnly",
    },
    responseBody: `<html><body>${"x".repeat(data.bodyBytes || 64)}</body></html>`,
    monitorStepId: "step",
  };

  if (data.monitoredAt !== undefined) {
    check["monitoredAt"] = data.monitoredAt as JSONObject;
  }

  if (data.responseTimeInMs !== undefined) {
    check["responseTimeInMs"] = data.responseTimeInMs as number;
  }

  return check;
}

// A small, seeded generator: the same rows on every run.
function seededRandom(seed: number): () => number {
  let state: number = seed;

  return (): number => {
    state = (state * 1103515245 + 12345) % 2147483648;
    return state / 2147483648;
  };
}

function pick<T>(random: () => number, values: ReadonlyArray<T>): T {
  return values[Math.floor(random() * values.length)] as T;
}

// Rows of every shape the column has held, ties included.
function randomRows(random: () => number): Array<MonitorProbeTelemetryRow> {
  const moments: Array<unknown> = [
    at(0).toISOString(),
    at(30).toISOString(),
    at(30).toISOString(),
    at(60).toISOString(),
    { _type: "DateTime", value: at(45).toISOString() },
    "not a date",
    "",
    null,
    undefined,
    12,
  ];
  const responseTimes: Array<unknown> = [
    0,
    1.5,
    42,
    180,
    999,
    -1,
    "250",
    null,
    undefined,
  ];
  const rowCount: number = 1 + Math.floor(random() * 3);
  const rows: Array<MonitorProbeTelemetryRow> = [];

  for (let i: number = 0; i < rowCount; i++) {
    const log: JSONObject = {};
    const stepCount: number = 1 + Math.floor(random() * 3);

    for (let s: number = 0; s < stepCount; s++) {
      const stepId: string = pick(random, [
        `step-${s}`,
        ObjectID.generate().toString(),
        String(s),
      ]);

      log[stepId] = pick<unknown>(random, [
        websiteCheck({
          monitoredAt: pick(random, moments),
          responseTimeInMs: pick(random, responseTimes),
        }),
        websiteCheck({ responseTimeInMs: pick(random, responseTimes) }),
        websiteCheck({ monitoredAt: pick(random, moments) }),
        null,
        "a check that is text",
        [websiteCheck({ responseTimeInMs: 7 })],
      ]) as JSONObject;
    }

    rows.push({
      isEnabled: pick<boolean | null | undefined>(random, [
        true,
        true,
        false,
        null,
        undefined,
      ]),
      lastPingAt: pick<Date | string | null | undefined>(random, [
        at(-60),
        at(15),
        at(30),
        null,
        undefined,
      ]),
      lastMonitoringLog: pick<unknown>(random, [
        log,
        log,
        log,
        null,
        undefined,
        "text",
      ]),
    });
  }

  return rows;
}

function asComparable(telemetry: MonitorRowTelemetry): {
  lastCheckedAt: number | null;
  responseTimeInMs: number | null;
} {
  return {
    lastCheckedAt: telemetry.lastCheckedAt
      ? telemetry.lastCheckedAt.getTime()
      : null,
    responseTimeInMs: telemetry.responseTimeInMs,
  };
}

describe("MonitorListTelemetryUtil.getProbeTelemetry", () => {
  test("Last checked is the latest of the enabled probes' pings and checks; Response time is the latest check's", () => {
    const telemetry: MonitorRowTelemetry =
      MonitorListTelemetryUtil.getProbeTelemetry([
        {
          isEnabled: true,
          lastPingAt: at(0),
          lastMonitoringLog: {
            step1: { monitoredAt: at(0).toISOString(), responseTimeInMs: 180 },
          },
        },
        {
          isEnabled: true,
          lastPingAt: at(300),
          lastMonitoringLog: {
            step1: {
              monitoredAt: at(300).toISOString(),
              responseTimeInMs: 42,
            },
          },
        },
        // A disabled probe counts for nothing while another is enabled.
        {
          isEnabled: false,
          lastPingAt: at(3600),
          lastMonitoringLog: {
            step1: {
              monitoredAt: at(3600).toISOString(),
              responseTimeInMs: 999,
            },
          },
        },
      ]);

    expect(telemetry.lastCheckedAt?.toISOString()).toBe(at(300).toISOString());
    expect(telemetry.responseTimeInMs).toBe(42);
  });

  test("with every probe disabled, all of them count", () => {
    expect(
      asComparable(
        MonitorListTelemetryUtil.getProbeTelemetry([
          {
            isEnabled: false,
            lastPingAt: at(10),
            lastMonitoringLog: {
              a: { monitoredAt: at(20).toISOString(), responseTimeInMs: 5 },
            },
          },
        ]),
      ),
    ).toEqual({ lastCheckedAt: at(20).getTime(), responseTimeInMs: 5 });
  });

  test("a check with no time of its own counts as at its probe's last ping", () => {
    expect(
      asComparable(
        MonitorListTelemetryUtil.getProbeTelemetry([
          {
            lastPingAt: at(10),
            lastMonitoringLog: { a: { responseTimeInMs: 70 } },
          },
          {
            lastPingAt: at(5),
            lastMonitoringLog: {
              a: { monitoredAt: at(8).toISOString(), responseTimeInMs: 30 },
            },
          },
        ]),
      ),
    ).toEqual({ lastCheckedAt: at(10).getTime(), responseTimeInMs: 70 });
  });

  test("checks at the same moment go to the one read last: the later probe row, then the later step", () => {
    const same: string = at(60).toISOString();

    expect(
      MonitorListTelemetryUtil.getProbeTelemetry([
        {
          lastMonitoringLog: { a: { monitoredAt: same, responseTimeInMs: 1 } },
        },
        {
          lastMonitoringLog: { a: { monitoredAt: same, responseTimeInMs: 2 } },
        },
      ]).responseTimeInMs,
    ).toBe(2);

    expect(
      MonitorListTelemetryUtil.getProbeTelemetry([
        {
          lastMonitoringLog: {
            a: { monitoredAt: same, responseTimeInMs: 1 },
            b: { monitoredAt: same, responseTimeInMs: 2 },
          },
        },
      ]).responseTimeInMs,
    ).toBe(2);
  });

  test("a date OneUptime typed ({ _type: DateTime }) is read as its date", () => {
    expect(
      asComparable(
        MonitorListTelemetryUtil.getProbeTelemetry([
          {
            lastMonitoringLog: {
              a: {
                monitoredAt: { _type: "DateTime", value: at(90).toISOString() },
                responseTimeInMs: 12,
              },
            },
          },
        ]),
      ),
    ).toEqual({ lastCheckedAt: at(90).getTime(), responseTimeInMs: 12 });
  });

  test("what cannot be read counts for nothing: no rows, bad dates, negative or text response times, checks that are not objects", () => {
    expect(MonitorListTelemetryUtil.getProbeTelemetry([])).toEqual({
      lastCheckedAt: null,
      responseTimeInMs: null,
    });

    expect(
      MonitorListTelemetryUtil.getProbeTelemetry([
        {
          lastPingAt: "not a date",
          lastMonitoringLog: {
            a: { monitoredAt: "not a date", responseTimeInMs: -5 },
            b: { monitoredAt: "", responseTimeInMs: "250" },
            c: "a check that is text",
            d: null,
          },
        },
        { lastMonitoringLog: "text" },
      ]),
    ).toEqual({ lastCheckedAt: null, responseTimeInMs: null });
  });

  test("gives what the list's own reading gave, on 3,000 sets of rows of every shape", () => {
    const random: () => number = seededRandom(12427);
    let withResponseTime: number = 0;
    let withCheckTime: number = 0;

    for (let i: number = 0; i < 3000; i++) {
      const rows: Array<MonitorProbeTelemetryRow> = randomRows(random);
      const now: MonitorRowTelemetry =
        MonitorListTelemetryUtil.getProbeTelemetry(rows);

      expect(asComparable(now)).toEqual(
        asComparable(listReadingBefore12427(rows)),
      );

      withResponseTime += now.responseTimeInMs === null ? 0 : 1;
      withCheckTime += now.lastCheckedAt === null ? 0 : 1;
    }

    // The sets were not all empty: most had values to compare.
    expect(withResponseTime).toBeGreaterThan(500);
    expect(withCheckTime).toBeGreaterThan(1500);
  });

  test("each check cut down to its monitoredAt and responseTimeInMs - and a check that is not an object left out - gives the same values as the whole check", () => {
    const random: () => number = seededRandom(20261203);

    for (let i: number = 0; i < 3000; i++) {
      const rows: Array<MonitorProbeTelemetryRow> = randomRows(random);
      const cut: Array<MonitorProbeTelemetryRow> = rows.map(
        (row: MonitorProbeTelemetryRow): MonitorProbeTelemetryRow => {
          return {
            ...row,
            lastMonitoringLog: cutToTheTwoFields(row.lastMonitoringLog),
          };
        },
      );

      expect(
        asComparable(MonitorListTelemetryUtil.getProbeTelemetry(cut)),
      ).toEqual(asComparable(MonitorListTelemetryUtil.getProbeTelemetry(rows)));
    }
  });
});

describe("MonitorListTelemetryUtil.readRequest", () => {
  test("reads the monitor ids, each once", () => {
    const id: string = ObjectID.generate().toString();
    const other: string = ObjectID.generate().toString();

    expect(
      MonitorListTelemetryUtil.readRequest({
        monitorIds: [id, other, id.toUpperCase()],
      }).map((monitorId: ObjectID): string => {
        return monitorId.toString();
      }),
    ).toEqual([id, other]);

    expect(MonitorListTelemetryUtil.readRequest({ monitorIds: [] })).toEqual(
      [],
    );
  });

  test(`refuses more than ${MAX_MONITORS_PER_LIST_TELEMETRY_READ} monitors, an id that is not a UUID, and a body with no list`, () => {
    const tooMany: Array<string> = Array.from(
      { length: MAX_MONITORS_PER_LIST_TELEMETRY_READ + 1 },
      (): string => {
        return ObjectID.generate().toString();
      },
    );

    expect(
      MonitorListTelemetryUtil.readRequest({
        monitorIds: tooMany.slice(0, MAX_MONITORS_PER_LIST_TELEMETRY_READ),
      }),
    ).toHaveLength(MAX_MONITORS_PER_LIST_TELEMETRY_READ);

    for (const body of [
      { monitorIds: tooMany },
      { monitorIds: ["not-a-uuid"] },
      { monitorIds: [42] },
      { monitorIds: "0193c0de-7777-4aaa-8bbb-000000000007" },
      {},
      null,
      [],
    ]) {
      expect(() => {
        return MonitorListTelemetryUtil.readRequest(body);
      }).toThrow(BadDataException);
    }
  });
});

describe("MonitorListTelemetryUtil's answer", () => {
  test("goes over the wire and back with every value as it was", () => {
    const telemetry: Map<string, MonitorRowTelemetry> = new Map([
      [
        ObjectID.generate().toString(),
        { lastCheckedAt: new Date(T0 + 123), responseTimeInMs: 42.125 },
      ],
      [
        ObjectID.generate().toString(),
        { lastCheckedAt: at(5), responseTimeInMs: null },
      ],
      [
        ObjectID.generate().toString(),
        { lastCheckedAt: null, responseTimeInMs: null },
      ],
    ]);

    const back: Map<string, MonitorRowTelemetry> =
      MonitorListTelemetryUtil.fromJSON(
        JSON.parse(
          JSON.stringify(MonitorListTelemetryUtil.toJSON(telemetry)),
        ) as JSONObject,
      );

    expect(back).toEqual(telemetry);
  });

  test("an answer with no list of monitors is refused; an entry that cannot be read is skipped, a value that cannot be read is a dash", () => {
    for (const answer of [null, {}, { monitors: "x" }, []]) {
      expect(() => {
        return MonitorListTelemetryUtil.fromJSON(answer);
      }).toThrow(BadDataException);
    }

    const id: string = ObjectID.generate().toString();

    expect(
      MonitorListTelemetryUtil.fromJSON({
        monitors: [
          null,
          "x",
          { monitorId: 42 },
          { monitorId: "" },
          {
            monitorId: id,
            lastCheckedAt: "not a date",
            responseTimeInMs: -3,
          },
        ],
      }),
    ).toEqual(new Map([[id, { lastCheckedAt: null, responseTimeInMs: null }]]));
  });

  test("a page of 50 monitors is answered in well under 10 KB, whatever the values", () => {
    const telemetry: Map<string, MonitorRowTelemetry> = new Map();

    for (let i: number = 0; i < 50; i++) {
      telemetry.set(ObjectID.generate().toString(), {
        lastCheckedAt: new Date(T0 + i),
        // The longest a double prints.
        responseTimeInMs: 123456.78901234567,
      });
    }

    const json: MonitorListTelemetryJSON =
      MonitorListTelemetryUtil.toJSON(telemetry);
    const bytes: number = Buffer.byteLength(JSON.stringify(json), "utf8");

    expect(json.monitors).toHaveLength(50);
    expect(bytes).toBeLessThan(10 * 1024);
  });
});
