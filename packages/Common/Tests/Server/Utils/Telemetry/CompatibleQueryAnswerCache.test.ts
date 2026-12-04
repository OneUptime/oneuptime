import GlobalCache from "../../../../Server/Infrastructure/GlobalCache";
import SingleFlight from "../../../../Server/Utils/SingleFlight";
import CompatibleQueryAnswerCache, {
  CompatibleQueryAnswerApi,
  CompatibleQueryAnswerKey,
  CompatibleQueryAnswerRequest,
  CompatibleQueryAnswerRoute,
  CompatibleQueryAnswerSlot,
} from "../../../../Server/Utils/Telemetry/CompatibleQueryAnswerCache";
import { TelemetryServiceFilter } from "../../../../Server/Utils/Telemetry/TelemetryReadScope";
import DatabaseNotConnectedException from "../../../../Types/Exception/DatabaseNotConnectedException";
import { JSONObject } from "../../../../Types/JSON";
import JSONFunctions from "../../../../Types/JSONFunctions";
import ObjectID from "../../../../Types/ObjectID";
import {
  afterEach,
  beforeEach,
  describe,
  expect,
  jest,
  test,
} from "@jest/globals";
import { Mock } from "jest-mock";

/*
 * Where the Prometheus- and Loki-compatible query APIs keep an answer, and
 * for how long (#12266): a window that ends now is snapped to its slot and
 * shared by everyone who asks it of the same services; any other window
 * is kept for exactly what was asked; callers who may read different
 * services, other projects, other routes and other parameters never share
 * one; and an answer comes back exactly as it was sent.
 */

const PROJECT: ObjectID = new ObjectID("5a6d3b1c-7f8e-4a2b-9c0d-1e2f3a4b5c6d");
const OTHER_PROJECT: ObjectID = new ObjectID(
  "6b7e4c2d-8091-4b3c-8d1e-2f3a4b5c6d7e",
);
const SERVICE_A: ObjectID = new ObjectID(
  "0f1e2d3c-4b5a-4968-8776-655443322110",
);
const SERVICE_B: ObjectID = new ObjectID(
  "1a2b3c4d-5e6f-4a7b-8c9d-0e1f2a3b4c5d",
);

// A slot boundary for every window length: a multiple of five minutes.
const NOW_MS: number = 1_800_000_000_000;
const SECOND: number = 1000;
const MINUTE: number = 60 * SECOND;
const HOUR: number = 60 * MINUTE;
const DAY: number = 24 * HOUR;

const request: (
  overrides?: Partial<CompatibleQueryAnswerRequest>,
) => CompatibleQueryAnswerRequest = (
  overrides?: Partial<CompatibleQueryAnswerRequest>,
): CompatibleQueryAnswerRequest => {
  return {
    api: CompatibleQueryAnswerApi.Prometheus,
    route: CompatibleQueryAnswerRoute.QueryRange,
    projectId: PROJECT,
    serviceFilter: { serviceIds: [SERVICE_A] },
    nowMs: NOW_MS,
    startMs: NOW_MS - HOUR,
    endMs: NOW_MS,
    parameters: { query: "sum(rate(http_requests_total[5m]))", stepMs: 15000 },
    ...overrides,
  };
};

const slotOf: (
  overrides?: Partial<CompatibleQueryAnswerRequest>,
) => CompatibleQueryAnswerSlot = (
  overrides?: Partial<CompatibleQueryAnswerRequest>,
): CompatibleQueryAnswerSlot => {
  return CompatibleQueryAnswerCache.getSlot(request(overrides));
};

describe("CompatibleQueryAnswerCache.getSlot: how long an answer is kept", () => {
  test.each([
    ["an instant query", 15, 0],
    ["a window of an hour", 15, HOUR],
    ["a window of a day", 30, DAY],
    ["a window of three days", 45, 3 * DAY],
    ["a window of a week", 60, 7 * DAY],
    ["a window of thirty days", 60, 30 * DAY],
  ])(
    "%s is kept for %i seconds, as the in-app charts' windows are",
    (_name: string, ttlSeconds: number, lengthMs: number) => {
      expect(
        slotOf({ startMs: NOW_MS - lengthMs, endMs: NOW_MS }).ttlSeconds,
      ).toBe(ttlSeconds);
      expect(slotOf({ startMs: 1000 - lengthMs, endMs: 1000 }).ttlSeconds).toBe(
        ttlSeconds,
      );
    },
  );

  test("each API and route keeps its answers apart", () => {
    const namespaces: Array<string> = [
      CompatibleQueryAnswerApi.Prometheus,
      CompatibleQueryAnswerApi.Loki,
    ].flatMap((api: CompatibleQueryAnswerApi): Array<string> => {
      return [
        CompatibleQueryAnswerRoute.Query,
        CompatibleQueryAnswerRoute.QueryRange,
      ].map((route: CompatibleQueryAnswerRoute): string => {
        return slotOf({ api, route }).namespace;
      });
    });

    expect(namespaces).toEqual([
      "compatible-query-prometheus-query",
      "compatible-query-prometheus-query_range",
      "compatible-query-loki-query",
      "compatible-query-loki-query_range",
    ]);
  });

  test("the key names its project, so projects never share an answer", () => {
    const mine: CompatibleQueryAnswerSlot = slotOf();
    const theirs: CompatibleQueryAnswerSlot = slotOf({
      projectId: OTHER_PROJECT,
    });

    expect(mine.key.startsWith(`${PROJECT.toString()}:`)).toBe(true);
    expect(theirs.key.startsWith(`${OTHER_PROJECT.toString()}:`)).toBe(true);
    expect(theirs.key).not.toBe(mine.key);
  });
});

describe("CompatibleQueryAnswerCache.getSlot: a window that ends now is shared by its slot", () => {
  test("windows that end within the same 15 seconds share an answer", () => {
    const first: CompatibleQueryAnswerSlot = slotOf();

    expect(first.isSnapped).toBe(true);

    for (const laterMs of [1, 5 * SECOND, 14 * SECOND, 14_999]) {
      const later: CompatibleQueryAnswerSlot = slotOf({
        nowMs: NOW_MS + laterMs,
        startMs: NOW_MS - HOUR + laterMs,
        endMs: NOW_MS + laterMs,
      });

      expect(later.isSnapped).toBe(true);
      expect(later.key).toBe(first.key);
    }
  });

  test("the next slot is worked out again", () => {
    const next: CompatibleQueryAnswerSlot = slotOf({
      nowMs: NOW_MS + 15 * SECOND,
      startMs: NOW_MS - HOUR + 15 * SECOND,
      endMs: NOW_MS + 15 * SECOND,
    });

    expect(next.isSnapped).toBe(true);
    expect(next.key).not.toBe(slotOf().key);
  });

  test("a day's window is shared within its minute", () => {
    const first: CompatibleQueryAnswerSlot = slotOf({
      startMs: NOW_MS - DAY,
    });
    const later: CompatibleQueryAnswerSlot = slotOf({
      nowMs: NOW_MS + 59 * SECOND,
      startMs: NOW_MS - DAY + 59 * SECOND,
      endMs: NOW_MS + 59 * SECOND,
    });
    const nextMinute: CompatibleQueryAnswerSlot = slotOf({
      nowMs: NOW_MS + MINUTE,
      startMs: NOW_MS - DAY + MINUTE,
      endMs: NOW_MS + MINUTE,
    });

    expect(later.key).toBe(first.key);
    expect(nextMinute.key).not.toBe(first.key);
  });

  test("an end within a slot before now, or after it, is still now", () => {
    // An hour's window ending `endMs`: its slot is 15 seconds.
    const hourTo: (endMs: number) => CompatibleQueryAnswerSlot = (
      endMs: number,
    ): CompatibleQueryAnswerSlot => {
      return slotOf({ startMs: endMs - HOUR, endMs });
    };

    // Grafana aligns a range query's end to its step, before now.
    expect(hourTo(NOW_MS - 15 * SECOND).isSnapped).toBe(true);
    // A client's clock a little ahead of the server's.
    expect(hourTo(NOW_MS + 15 * SECOND).isSnapped).toBe(true);
    expect(hourTo(NOW_MS - 15 * SECOND - 1).isSnapped).toBe(false);
    expect(hourTo(NOW_MS + 15 * SECOND + 1).isSnapped).toBe(false);

    // A day's window: its slot is a minute.
    expect(
      slotOf({ startMs: NOW_MS - DAY - MINUTE, endMs: NOW_MS - MINUTE })
        .isSnapped,
    ).toBe(true);
    expect(
      slotOf({ startMs: NOW_MS - DAY - MINUTE - 1, endMs: NOW_MS - MINUTE - 1 })
        .isSnapped,
    ).toBe(false);
  });

  test("an instant query at now is shared by its slot", () => {
    const at: (timeMs: number, nowMs: number) => CompatibleQueryAnswerSlot = (
      timeMs: number,
      nowMs: number,
    ): CompatibleQueryAnswerSlot => {
      return slotOf({
        route: CompatibleQueryAnswerRoute.Query,
        nowMs,
        startMs: timeMs,
        endMs: timeMs,
        parameters: { query: "up" },
      });
    };

    expect(at(NOW_MS + 3_217, NOW_MS + 3_217).key).toBe(
      at(NOW_MS + 11_004, NOW_MS + 11_004).key,
    );
    expect(at(NOW_MS + 15_000, NOW_MS + 15_000).key).not.toBe(
      at(NOW_MS, NOW_MS).key,
    );
  });
});

describe("CompatibleQueryAnswerCache.getSlot: any other window is kept for exactly what was asked", () => {
  const past: Partial<CompatibleQueryAnswerRequest> = {
    startMs: NOW_MS - 3 * HOUR,
    endMs: NOW_MS - 2 * HOUR,
  };

  test("a past window is not snapped: a millisecond apart is another answer", () => {
    const first: CompatibleQueryAnswerSlot = slotOf(past);

    expect(first.isSnapped).toBe(false);
    expect(slotOf(past).key).toBe(first.key);
    expect(slotOf({ ...past, endMs: past.endMs! + 1 }).key).not.toBe(first.key);
    expect(slotOf({ ...past, startMs: past.startMs! + 1 }).key).not.toBe(
      first.key,
    );
  });

  test("a past window's key does not move with now", () => {
    expect(slotOf({ ...past, nowMs: NOW_MS + 7 * SECOND }).key).toBe(
      slotOf(past).key,
    );
  });

  test("a window finer than a millisecond is kept to the precision it names", () => {
    const window: (
      startNs: string,
      endNs: string,
    ) => CompatibleQueryAnswerSlot = (
      startNs: string,
      endNs: string,
    ): CompatibleQueryAnswerSlot => {
      return slotOf({
        ...past,
        api: CompatibleQueryAnswerApi.Loki,
        exactWindow: { startNs, endNs },
      });
    };

    // The same milliseconds, a nanosecond apart: a client paging back.
    expect(window("1799989200000000000", "1799992800000000123").key).toBe(
      window("1799989200000000000", "1799992800000000123").key,
    );
    expect(window("1799989200000000000", "1799992800000000124").key).not.toBe(
      window("1799989200000000000", "1799992800000000123").key,
    );
  });

  test("a snapped window and an exact one of the same times never share an answer", () => {
    // Ends now, already on its slot: snapped, its times unchanged.
    const snapped: CompatibleQueryAnswerSlot = slotOf();
    // The same times, asked 20 seconds later: no longer now, so exact.
    const exact: CompatibleQueryAnswerSlot = slotOf({
      nowMs: NOW_MS + 20 * SECOND,
    });

    expect(snapped.isSnapped).toBe(true);
    expect(exact.isSnapped).toBe(false);
    expect(exact.key).not.toBe(snapped.key);
  });
});

describe("CompatibleQueryAnswerCache.getSlot: callers who may read different services never share an answer", () => {
  const keyOf: (serviceFilter: TelemetryServiceFilter) => string = (
    serviceFilter: TelemetryServiceFilter,
  ): string => {
    return slotOf({ serviceFilter }).key;
  };

  test("every scope is its own answer", () => {
    const keys: Array<string> = [
      keyOf({}),
      keyOf({ serviceIds: [SERVICE_A] }),
      keyOf({ serviceIds: [SERVICE_B] }),
      keyOf({ serviceIds: [SERVICE_A, SERVICE_B] }),
      keyOf({ excludedServiceIds: [SERVICE_B] }),
      keyOf({ serviceIds: [SERVICE_A], excludedServiceIds: [SERVICE_B] }),
      // An empty list is kept apart from no list, whatever a reader makes of it.
      keyOf({ serviceIds: [] }),
      keyOf({ excludedServiceIds: [] }),
    ];

    expect(new Set(keys).size).toBe(keys.length);
  });

  test("the same services in another order are the same scope", () => {
    expect(keyOf({ serviceIds: [SERVICE_B, SERVICE_A] })).toBe(
      keyOf({ serviceIds: [SERVICE_A, SERVICE_B] }),
    );
    expect(
      keyOf({
        serviceIds: [new ObjectID(SERVICE_A.toString())],
        excludedServiceIds: [SERVICE_B],
      }),
    ).toBe(keyOf({ serviceIds: [SERVICE_A], excludedServiceIds: [SERVICE_B] }));
  });

  test("no list and an undefined one are the same scope", () => {
    expect(
      keyOf({ serviceIds: undefined, excludedServiceIds: undefined }),
    ).toBe(keyOf({}));
  });
});

describe("CompatibleQueryAnswerCache.getSlot: every parameter is part of the key", () => {
  test("another query, step, limit, direction or interval is another answer", () => {
    const base: JSONObject = {
      query: 'sum(count_over_time({service_name="api"}[1m]))',
      limit: 100,
      direction: "backward",
      stepMs: 15000,
      intervalMs: 0,
    };
    const variations: Array<JSONObject> = [
      { ...base, query: 'sum(count_over_time({service_name="web"}[1m]))' },
      { ...base, query: 'sum(count_over_time({service_name="api"}[1m])) ' },
      { ...base, limit: 1000 },
      { ...base, direction: "forward" },
      { ...base, stepMs: 30000 },
      { ...base, intervalMs: 1000 },
    ];
    const baseKey: string = slotOf({ parameters: base }).key;

    for (const parameters of variations) {
      expect(slotOf({ parameters }).key).not.toBe(baseKey);
    }
  });

  test("the order parameters are listed in does not matter", () => {
    expect(slotOf({ parameters: { stepMs: 15000, query: "up" } }).key).toBe(
      slotOf({ parameters: { query: "up", stepMs: 15000 } }).key,
    );
  });
});

// --- Answers --------------------------------------------------------------

/*
 * Redis as GlobalCache's own code reads and writes it: the text it keeps,
 * so what JSONFunctions makes of an answer on the way in and out is what
 * happens here.
 */
const strings: Map<string, { value: string; expiresInSeconds?: number }> =
  new Map<string, { value: string; expiresInSeconds?: number }>();

const keepStringsInMemory: () => void = (): void => {
  jest
    .spyOn(GlobalCache, "getString")
    .mockImplementation(
      async (namespace: string, key: string): Promise<string | null> => {
        return strings.get(`${namespace}|${key}`)?.value ?? null;
      },
    );
  jest
    .spyOn(GlobalCache, "setString")
    .mockImplementation(
      async (
        namespace: string,
        key: string,
        value: string,
        options: { expiresInSeconds?: number | undefined },
      ): Promise<void> => {
        strings.set(`${namespace}|${key}`, {
          value,
          ...(options?.expiresInSeconds !== undefined
            ? { expiresInSeconds: options.expiresInSeconds }
            : {}),
        });
      },
    );
};

const KEY: CompatibleQueryAnswerKey = {
  startMs: NOW_MS - HOUR,
  endMs: NOW_MS,
  parameters: { query: "http_requests_total", stepMs: 15000 },
};

// A Prometheus answer whose series carries labels GlobalCache's reader would read as one of OneUptime's types.
const ANSWER: JSONObject = {
  status: "success",
  data: {
    resultType: "matrix",
    result: [
      {
        metric: {
          __name__: "http_requests_total",
          _type: "ObjectID",
          value: "a-label-value",
          service_name: "checkout",
        },
        values: [
          [1799996400, "1"],
          [1799996415, "1.5"],
        ],
      },
      {
        metric: JSON.parse(
          '{"__proto__":"a-label-named-proto","service_name":"payments"}',
        ) as JSONObject,
        values: [[1799996400, "-0.25"]],
      },
    ],
  },
} as unknown as JSONObject;

const answerOf: (data: {
  readKey?: () => CompatibleQueryAnswerKey | null;
  work: () => Promise<JSONObject>;
  serviceFilter?: TelemetryServiceFilter;
  nowMs?: number;
}) => Promise<JSONObject> = (data: {
  readKey?: () => CompatibleQueryAnswerKey | null;
  work: () => Promise<JSONObject>;
  serviceFilter?: TelemetryServiceFilter;
  nowMs?: number;
}): Promise<JSONObject> => {
  return CompatibleQueryAnswerCache.answer({
    api: CompatibleQueryAnswerApi.Prometheus,
    route: CompatibleQueryAnswerRoute.QueryRange,
    projectId: PROJECT,
    serviceFilter: data.serviceFilter || { serviceIds: [SERVICE_A] },
    nowMs: data.nowMs ?? NOW_MS,
    readKey:
      data.readKey ||
      ((): CompatibleQueryAnswerKey => {
        return KEY;
      }),
    work: data.work,
  });
};

describe("CompatibleQueryAnswerCache.answer", () => {
  beforeEach(() => {
    strings.clear();
    SingleFlight.clear();
    keepStringsInMemory();
  });

  afterEach(() => {
    jest.restoreAllMocks();
  });

  test("the first request works the answer out and keeps it; the next of the slot is answered from it", async () => {
    const work: Mock<() => Promise<JSONObject>> = jest.fn(
      async (): Promise<JSONObject> => {
        return ANSWER;
      },
    );

    const first: JSONObject = await answerOf({ work });
    const second: JSONObject = await answerOf({
      work,
      nowMs: NOW_MS + 9 * SECOND,
    });

    expect(work).toHaveBeenCalledTimes(1);
    expect(JSON.stringify(first)).toBe(JSON.stringify(ANSWER));
    expect(JSON.stringify(second)).toBe(JSON.stringify(ANSWER));
    expect(strings.size).toBe(1);
    expect(Array.from(strings.values())[0]!.expiresInSeconds).toBe(15);
  });

  test("a kept answer comes back exactly as it was sent, labels named _type, value and __proto__ included", async () => {
    await answerOf({
      work: async (): Promise<JSONObject> => {
        return ANSWER;
      },
    });

    const hit: JSONObject = await answerOf({
      work: async (): Promise<JSONObject> => {
        throw new Error("a hit does not work the answer out");
      },
    });
    const series: Array<JSONObject> = (hit["data"] as JSONObject)[
      "result"
    ] as Array<JSONObject>;

    expect(JSON.stringify(hit)).toBe(JSON.stringify(ANSWER));
    expect(series[0]!["metric"]).toEqual({
      __name__: "http_requests_total",
      _type: "ObjectID",
      value: "a-label-value",
      service_name: "checkout",
    });
    expect(
      Object.getOwnPropertyDescriptor(series[1]!["metric"], "__proto__")?.value,
    ).toBe("a-label-named-proto");
    expect(Object.getPrototypeOf(series[1]!["metric"])).toBe(Object.prototype);
  });

  test("kept as the answer itself, GlobalCache's reader would have turned that series' labels into an ObjectID", () => {
    // Why the answer is kept as its JSON text: this is what reading it back as an object does.
    const readBack: JSONObject = JSONFunctions.deserialize(
      JSONFunctions.parse(
        JSON.stringify(JSONFunctions.serialize(ANSWER)),
      ) as JSONObject,
    );
    const series: Array<JSONObject> = (readBack["data"] as JSONObject)[
      "result"
    ] as Array<JSONObject>;

    expect(series[0]!["metric"]).toBeInstanceOf(ObjectID);
    expect(JSON.stringify(readBack)).not.toBe(JSON.stringify(ANSWER));
  });

  test("callers with other services work their own answer out", async () => {
    const work: Mock<() => Promise<JSONObject>> = jest.fn(
      async (): Promise<JSONObject> => {
        return ANSWER;
      },
    );

    await answerOf({ work });
    await answerOf({ work, serviceFilter: { serviceIds: [SERVICE_B] } });
    await answerOf({ work, serviceFilter: {} });
    await answerOf({
      work,
      serviceFilter: { excludedServiceIds: [SERVICE_A] },
    });
    await answerOf({ work });

    expect(work).toHaveBeenCalledTimes(4);
    expect(strings.size).toBe(4);
  });

  test("an answer that fails is not kept, and the next request works it out again", async () => {
    const work: Mock<() => Promise<JSONObject>> = jest
      .fn(async (): Promise<JSONObject> => {
        return ANSWER;
      })
      .mockRejectedValueOnce(new Error("The read ran out of time."));

    await expect(answerOf({ work })).rejects.toThrow(
      "The read ran out of time.",
    );
    expect(strings.size).toBe(0);

    expect(JSON.stringify(await answerOf({ work }))).toBe(
      JSON.stringify(ANSWER),
    );
    expect(work).toHaveBeenCalledTimes(2);
    expect(strings.size).toBe(1);
  });

  test("a request whose parameters do not read is worked out, and never kept: work says what is wrong", async () => {
    const work: Mock<() => Promise<JSONObject>> = jest.fn(
      async (): Promise<JSONObject> => {
        throw new Error("The step parameter is required, such as 15s.");
      },
    );
    const readKey: () => CompatibleQueryAnswerKey = (): never => {
      throw new Error("The step parameter is required, such as 15s.");
    };

    await expect(answerOf({ work, readKey })).rejects.toThrow(
      "The step parameter is required",
    );
    await expect(answerOf({ work, readKey })).rejects.toThrow(
      "The step parameter is required",
    );

    expect(work).toHaveBeenCalledTimes(2);
    expect(GlobalCache.getString).not.toHaveBeenCalled();
    expect(strings.size).toBe(0);
  });

  test("an answer its route does not keep is worked out every time", async () => {
    const work: Mock<() => Promise<JSONObject>> = jest.fn(
      async (): Promise<JSONObject> => {
        return ANSWER;
      },
    );
    const readKey: () => null = (): null => {
      return null;
    };

    await answerOf({ work, readKey });
    await answerOf({ work, readKey });

    expect(work).toHaveBeenCalledTimes(2);
    expect(GlobalCache.getString).not.toHaveBeenCalled();
    expect(strings.size).toBe(0);
  });

  test("something kept under the key that is not an answer is worked out again", async () => {
    const slot: CompatibleQueryAnswerSlot = CompatibleQueryAnswerCache.getSlot({
      ...KEY,
      api: CompatibleQueryAnswerApi.Prometheus,
      route: CompatibleQueryAnswerRoute.QueryRange,
      projectId: PROJECT,
      serviceFilter: { serviceIds: [SERVICE_A] },
      nowMs: NOW_MS,
    });
    strings.set(`${slot.namespace}|${slot.key}`, {
      value: JSON.stringify({ status: "success", data: {} }),
    });

    const work: Mock<() => Promise<JSONObject>> = jest.fn(
      async (): Promise<JSONObject> => {
        return ANSWER;
      },
    );

    expect(JSON.stringify(await answerOf({ work }))).toBe(
      JSON.stringify(ANSWER),
    );
    expect(work).toHaveBeenCalledTimes(1);
  });

  test("without Redis every request is worked out, and identical ones at the same time share one", async () => {
    jest
      .spyOn(GlobalCache, "getString")
      .mockRejectedValue(new DatabaseNotConnectedException());
    jest
      .spyOn(GlobalCache, "setString")
      .mockRejectedValue(new DatabaseNotConnectedException());

    let release: () => void = (): void => {
      // set below
    };
    const released: Promise<void> = new Promise<void>((resolve: () => void) => {
      release = resolve;
    });
    const work: Mock<() => Promise<JSONObject>> = jest.fn(
      async (): Promise<JSONObject> => {
        await released;
        return ANSWER;
      },
    );

    // Who has asked for the slot's answer: run is generic, so only its calls are typed.
    const flights: { mock: { calls: Array<Array<unknown>> } } = jest.spyOn(
      SingleFlight,
      "run",
    );

    const both: Promise<Array<PromiseSettledResult<JSONObject>>> =
      Promise.allSettled([
        answerOf({ work }),
        answerOf({ work, nowMs: NOW_MS + 4 * SECOND }),
      ]);

    // Both have asked before the first is answered.
    try {
      for (
        let turn: number = 0;
        turn < 500 && flights.mock.calls.length < 2;
        turn++
      ) {
        await new Promise<void>((resolve: () => void) => {
          setTimeout(resolve, 0);
        });
      }
    } finally {
      release();
    }

    expect(flights.mock.calls).toHaveLength(2);
    expect(flights.mock.calls[1]![0]).toBe(flights.mock.calls[0]![0]);

    const answers: Array<JSONObject> = (await both).map(
      (outcome: PromiseSettledResult<JSONObject>): JSONObject => {
        if (outcome.status === "rejected") {
          throw outcome.reason;
        }

        return outcome.value;
      },
    );

    expect(work).toHaveBeenCalledTimes(1);
    expect(JSON.stringify(answers[0])).toBe(JSON.stringify(ANSWER));
    expect(JSON.stringify(answers[1])).toBe(JSON.stringify(ANSWER));

    // Nothing was kept, so the next one works it out again.
    await answerOf({ work });
    expect(work).toHaveBeenCalledTimes(2);
  });
});
